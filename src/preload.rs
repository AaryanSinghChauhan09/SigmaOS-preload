// SPDX-License-Identifier: GPL-3.0-or-later
// SigmaOS - Preload Application Preloading
// SigmaOS-native component
// Provides application preloading for faster launch times

extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Preload entry
#[derive(Debug)]
pub struct PreloadEntry {
    pub name: String,
    pub path: String,
    pub priority: u32,
    pub loaded: AtomicBool,
    pub last_loaded: AtomicU64, // unix timestamp (seconds)
    pub load_count: AtomicU32,
    /// Resident size accounted while loaded (bytes).
    size_bytes: AtomicU64,
}

impl PreloadEntry {
    pub fn new(name: String, path: String, priority: u32) -> Self {
        Self {
            name,
            path,
            priority,
            loaded: AtomicBool::new(false),
            last_loaded: AtomicU64::new(0),
            load_count: AtomicU32::new(0),
            size_bytes: AtomicU64::new(0),
        }
    }

    /// Mark as loaded
    pub fn mark_loaded(&self) {
        self.loaded.store(true, Ordering::Relaxed);
        self.load_count.fetch_add(1, Ordering::Relaxed);
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        self.last_loaded.store(secs, Ordering::Relaxed);
    }

    /// Mark as unloaded
    pub fn mark_unloaded(&self) {
        self.loaded.store(false, Ordering::Relaxed);
    }

    /// Is loaded
    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Relaxed)
    }

    /// Get load count
    pub fn get_load_count(&self) -> u32 {
        self.load_count.load(Ordering::Relaxed)
    }
}

/// Preload manager
pub struct PreloadManager {
    pub entries: BTreeMap<String, PreloadEntry>,
    pub enabled: AtomicBool,
    pub max_memory: u64,           // bytes
    pub current_memory: AtomicU64, // bytes
}

impl PreloadManager {
    pub fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            enabled: AtomicBool::new(true),
            max_memory: 512 * 1024 * 1024, // 512MB default
            current_memory: AtomicU64::new(0),
        }
    }

    /// Add preload entry
    pub fn add_entry(&mut self, entry: PreloadEntry) {
        self.entries.insert(entry.name.clone(), entry);
    }

    /// Get entry
    pub fn get_entry(&self, name: &str) -> Option<&PreloadEntry> {
        self.entries.get(name)
    }

    /// Get mutable entry
    pub fn get_entry_mut(&mut self, name: &str) -> Option<&mut PreloadEntry> {
        self.entries.get_mut(name)
    }

    /// Remove entry
    pub fn remove_entry(&mut self, name: &str) -> Result<(), &'static str> {
        self.entries.remove(name).ok_or("Entry not found")?;
        Ok(())
    }

    /// Load entry
    pub fn load_entry(&mut self, name: &str) -> Result<(), &'static str> {
        if !self.enabled.load(Ordering::Relaxed) {
            return Err("Preload disabled");
        }

        let entry = self.entries.get_mut(name).ok_or("Entry not found")?;
        if entry.is_loaded() {
            return Ok(());
        }

        // Read the file to populate the page cache (real preload).
        let meta = std::fs::metadata(&entry.path).map_err(|_| "Entry file not found")?;
        let size = meta.len();
        {
            use std::io::Read;
            let mut f = std::fs::File::open(&entry.path).map_err(|_| "Entry file not found")?;
            let mut buf = [0u8; 1024 * 1024];
            while f.read(&mut buf).map_err(|_| "Entry file unreadable")? > 0 {}
        }

        // Check memory limit against the real file size.
        let current = self.current_memory.load(Ordering::Relaxed);
        if current.saturating_add(size) > self.max_memory {
            return Err("Memory limit reached");
        }

        entry.size_bytes.store(size, Ordering::Relaxed);
        entry.mark_loaded();
        self.current_memory.fetch_add(size, Ordering::Relaxed);

        Ok(())
    }

    /// Unload entry
    pub fn unload_entry(&mut self, name: &str) -> Result<(), &'static str> {
        let entry = self.entries.get_mut(name).ok_or("Entry not found")?;
        if !entry.is_loaded() {
            return Err("Entry not loaded");
        }

        let freed = entry.size_bytes.swap(0, Ordering::Relaxed);
        entry.mark_unloaded();
        self.current_memory.fetch_sub(freed, Ordering::Relaxed);

        Ok(())
    }

    /// Load high priority entries
    pub fn load_high_priority(&mut self) -> Result<u32, &'static str> {
        if !self.enabled.load(Ordering::Relaxed) {
            return Err("Preload disabled");
        }

        let mut loaded = 0;
        let mut high_priority_names: Vec<(String, u32)> = self
            .entries
            .values()
            .filter(|e| !e.is_loaded() && e.priority >= 80)
            .map(|e| (e.name.clone(), e.priority))
            .collect();

        // Sort by priority (higher priority first)
        high_priority_names.sort_by_key(|a| core::cmp::Reverse(a.1));

        for (name, _) in high_priority_names {
            // Skip entries whose files are missing or over budget.
            if self.load_entry(&name).is_ok() {
                loaded += 1;
            }
        }

        Ok(loaded)
    }

    /// Unload all entries
    pub fn unload_all(&mut self) {
        for entry in self.entries.values() {
            entry.mark_unloaded();
        }
        self.current_memory.store(0, Ordering::Relaxed);
    }

    /// Get the accounted resident size of an entry (0 when unloaded).
    pub fn entry_size(&self, name: &str) -> u64 {
        self.entries
            .get(name)
            .map(|e| e.size_bytes.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    /// Enable preload
    pub fn enable(&self) {
        self.enabled.store(true, Ordering::Relaxed);
    }

    /// Disable preload
    pub fn disable(&self) {
        self.enabled.store(false, Ordering::Relaxed);
    }

    /// Set max memory
    pub fn set_max_memory(&mut self, max: u64) {
        self.max_memory = max;
    }

    /// Get current memory usage
    pub fn get_current_memory(&self) -> u64 {
        self.current_memory.load(Ordering::Relaxed)
    }

    /// Get loaded entries count
    pub fn get_loaded_count(&self) -> u32 {
        self.entries.values().filter(|e| e.is_loaded()).count() as u32
    }

    /// Get total entries count
    pub fn get_total_count(&self) -> u32 {
        self.entries.len() as u32
    }
}

impl Default for PreloadManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Global preload manager
static PRELOAD_MANAGER: std::sync::OnceLock<std::sync::Mutex<PreloadManager>> =
    std::sync::OnceLock::new();

/// Initialize preload manager
pub fn init_preload_manager() {
    let _ = PRELOAD_MANAGER.set(std::sync::Mutex::new(PreloadManager::new()));
}

/// Get global preload manager
pub fn get_preload_manager() -> Option<std::sync::MutexGuard<'static, PreloadManager>> {
    PRELOAD_MANAGER
        .get()
        .map(|m| m.lock().expect("PreloadManager lock poisoned"))
}

/// Add common applications to preload
pub fn add_common_preloads() {
    if let Some(mut manager) = get_preload_manager() {
        // Add common applications
        manager.add_entry(PreloadEntry::new(
            "firefox".to_string(),
            "/usr/bin/firefox".to_string(),
            90,
        ));
        manager.add_entry(PreloadEntry::new(
            "chromium".to_string(),
            "/usr/bin/chromium".to_string(),
            90,
        ));
        manager.add_entry(PreloadEntry::new(
            "libreoffice".to_string(),
            "/usr/bin/libreoffice".to_string(),
            80,
        ));
        manager.add_entry(PreloadEntry::new(
            "steam".to_string(),
            "/usr/bin/steam".to_string(),
            85,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Create a real temp file with `size` bytes; returns its path.
    fn tmpfile(tag: &str, size: usize) -> String {
        let path = std::env::temp_dir().join(format!(
            "preload-test-{}-{}-{}",
            std::process::id(),
            tag,
            size
        ));
        std::fs::write(&path, vec![0u8; size]).unwrap();
        path.to_str().unwrap().to_string()
    }

    #[test]
    fn test_preload_entry_init() {
        let entry = PreloadEntry::new("test".to_string(), "/bin/test".to_string(), 50);
        assert_eq!(entry.name, "test");
        assert_eq!(entry.priority, 50);
        assert!(!entry.is_loaded());
    }

    #[test]
    fn test_mark_loaded() {
        let entry = PreloadEntry::new("test".to_string(), "/bin/test".to_string(), 50);
        entry.mark_loaded();
        assert!(entry.is_loaded());
        assert_eq!(entry.get_load_count(), 1);
        assert!(entry.last_loaded.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn test_preload_manager() {
        let mut manager = PreloadManager::new();
        let entry = PreloadEntry::new("test".to_string(), "/bin/test".to_string(), 50);
        manager.add_entry(entry);
        assert!(manager.get_entry("test").is_some());
    }

    #[test]
    fn test_load_entry() {
        let path = tmpfile("load", 4096);
        let mut manager = PreloadManager::new();
        let entry = PreloadEntry::new("test".to_string(), path.clone(), 50);
        manager.add_entry(entry);
        manager.load_entry("test").unwrap();
        assert!(manager.get_entry("test").unwrap().is_loaded());
        assert_eq!(manager.entry_size("test"), 4096);
        assert_eq!(manager.get_current_memory(), 4096);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_load_entry_missing_file() {
        let mut manager = PreloadManager::new();
        let entry = PreloadEntry::new(
            "ghost".to_string(),
            "/nonexistent/preload-target".to_string(),
            50,
        );
        manager.add_entry(entry);
        assert!(manager.load_entry("ghost").is_err());
        assert!(!manager.get_entry("ghost").unwrap().is_loaded());
    }

    #[test]
    fn test_unload_entry() {
        let path = tmpfile("unload", 2048);
        let mut manager = PreloadManager::new();
        let entry = PreloadEntry::new("test".to_string(), path.clone(), 50);
        manager.add_entry(entry);
        manager.load_entry("test").unwrap();
        manager.unload_entry("test").unwrap();
        assert!(!manager.get_entry("test").unwrap().is_loaded());
        assert_eq!(manager.get_current_memory(), 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_load_high_priority() {
        let high_path = tmpfile("high", 1024);
        let low_path = tmpfile("low", 1024);
        let mut manager = PreloadManager::new();
        manager.add_entry(PreloadEntry::new("low".to_string(), low_path.clone(), 50));
        manager.add_entry(PreloadEntry::new("high".to_string(), high_path.clone(), 90));
        let loaded = manager.load_high_priority().unwrap();
        assert_eq!(loaded, 1);
        assert!(manager.get_entry("high").unwrap().is_loaded());
        assert!(!manager.get_entry("low").unwrap().is_loaded());
        let _ = std::fs::remove_file(&high_path);
        let _ = std::fs::remove_file(&low_path);
    }

    #[test]
    fn test_disable_preload() {
        let mut manager = PreloadManager::new();
        manager.disable();
        let entry = PreloadEntry::new("test".to_string(), "/bin/test".to_string(), 50);
        manager.add_entry(entry);
        assert!(manager.load_entry("test").is_err());
    }

    #[test]
    fn test_memory_limit() {
        let path = tmpfile("limit", 8192);
        let mut manager = PreloadManager::new();
        manager.set_max_memory(8192);
        let entry = PreloadEntry::new("test".to_string(), path.clone(), 50);
        manager.add_entry(entry);
        manager.load_entry("test").unwrap();
        // Second load is a no-op; force a second entry over the limit.
        manager.add_entry(PreloadEntry::new("other".to_string(), path.clone(), 50));
        assert!(manager.load_entry("other").is_err());
        let _ = std::fs::remove_file(&path);
    }
}
