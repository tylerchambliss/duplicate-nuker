//! High-performance parallel file scanner and duplicate detector for Duplicate Nuker.
//!
//! Supports four comparison modes:
//! - Content only (SHA-256 hash with size pre-filtering and 64 KB partial hash)
//! - Filename only, ignoring extension (e.g. `Song.mp3` == `Song.flac`)
//! - Exact filename (name + extension)
//! - Content AND exact filename

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CHUNK_SIZE: usize = 262_144; // 256 KB buffer for full SHA-256 hashing
pub const PARTIAL_READ_SIZE: usize = 65_536; // 64 KB header comparison

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMode {
    Content,
    NameNoExt,
    ExactName,
    ContentAndName,
}

impl MatchMode {
    pub fn description(self) -> &'static str {
        match self {
            MatchMode::Content => "Content only (SHA-256 Hash - Byte-for-byte exact)",
            MatchMode::NameNoExt => "Filename only, ignoring extension (e.g. Song.mp3 = Song.flac)",
            MatchMode::ExactName => "Exact Filename (Name + Extension)",
            MatchMode::ContentAndName => "Content AND Exact Filename",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DeleteFrom {
    A,
    B,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DuplicateItem {
    pub id: usize,
    pub target_path: PathBuf,
    pub master_path: PathBuf,
    pub file_name: String,
    pub file_size: u64,
    pub size_str: String,
    pub hash_val: String,
    pub checked: bool,
}

#[derive(Debug, Clone)]
pub struct CollectedFile {
    pub path: PathBuf,
    pub size: u64,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub duplicates: Vec<DuplicateItem>,
    pub total_keep_files: usize,
    pub total_target_files: usize,
    pub total_duplicate_bytes: u64,
    pub cancelled: bool,
}

pub type ProgressCallback<'a> = &'a (dyn Fn(u32, u32, &str) + Send + Sync);

/// Format bytes into a human-readable string (B, KB, MB, GB), matching original Python formatting.
pub fn format_size(bytes_val: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    if bytes_val < 1024 {
        format!("{bytes_val} B")
    } else if (bytes_val as f64) < MB {
        format!("{:.1} KB", (bytes_val as f64) / KB)
    } else if (bytes_val as f64) < GB {
        format!("{:.2} MB", (bytes_val as f64) / MB)
    } else {
        format!("{:.2} GB", (bytes_val as f64) / GB)
    }
}

/// Get filename without extension, in lowercase, matching Python `os.path.splitext(filename)[0].lower()`.
pub fn get_file_stem(filename: &str) -> String {
    let bytes = filename.as_bytes();
    let mut dot_index: Option<usize> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'.' {
            dot_index = Some(i);
        }
    }
    match dot_index {
        // Leading dot only (e.g. ".gitignore") has no extension in os.path.splitext
        Some(0) | None => filename.to_lowercase(),
        Some(idx) => {
            // Check if everything before idx is dots (like "..")
            if bytes[..idx].iter().all(|&b| b == b'.') {
                filename.to_lowercase()
            } else {
                filename[..idx].to_lowercase()
            }
        }
    }
}

/// Normalize path for self-comparison (avoids matching a file with itself).
fn normalize_path_key(path: &Path) -> String {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = resolved.to_string_lossy();
    let stripped = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if cfg!(windows) || cfg!(target_os = "macos") {
        stripped.to_lowercase()
    } else {
        stripped.to_string()
    }
}

/// Calculate SHA-256 hash of the first 64 KB of a file.
pub fn calculate_partial_hash(filepath: &Path) -> Option<String> {
    let mut file = File::open(filepath).ok()?;
    let mut buf = vec![0u8; PARTIAL_READ_SIZE];
    let mut total_read = 0usize;
    while total_read < PARTIAL_READ_SIZE {
        match file.read(&mut buf[total_read..]) {
            Ok(0) => break,
            Ok(n) => total_read += n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(&buf[..total_read]);
    Some(hex::encode(hasher.finalize()))
}

/// Calculate full SHA-256 hash of a file with cancellation checks.
pub fn calculate_full_hash(filepath: &Path, cancel_flag: Option<&AtomicBool>) -> Option<String> {
    let mut file = File::open(filepath).ok()?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return None;
        }
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }
    Some(hex::encode(hasher.finalize()))
}

/// High-performance iterative file collection, skipping symlinks and unreadable entries.
pub fn collect_files(
    folder: &Path,
    include_subfolders: bool,
    cancel_flag: Option<&AtomicBool>,
) -> Vec<CollectedFile> {
    let mut results = Vec::new();
    if !folder.is_dir() {
        return results;
    }

    let mut stack = vec![folder.to_path_buf()];
    while let Some(current_dir) = stack.pop() {
        if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
            break;
        }
        let entries = match fs::read_dir(&current_dir) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            if cancel_flag.is_some_and(|c| c.load(Ordering::Relaxed)) {
                break;
            }
            let file_type = match entry.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            if file_type.is_symlink() {
                continue;
            }
            let path = entry.path();
            if file_type.is_file() {
                if let Ok(meta) = entry.metadata() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    results.push(CollectedFile {
                        path,
                        size: meta.len(),
                        name,
                    });
                }
            } else if include_subfolders && file_type.is_dir() {
                stack.push(path);
            }
        }
    }

    results
}

#[derive(Default)]
struct KeepHashEntry {
    partial: Option<String>,
    full: Option<String>,
}

/// High-performance duplicate scanner with parallel folder indexing and multi-threaded verification.
pub struct DuplicateScanner {
    pub master_folder: PathBuf,
    pub compare_folder: PathBuf,
    pub delete_from: DeleteFrom,
    pub include_subfolders: bool,
    pub match_mode: MatchMode,
    cancel_flag: Arc<AtomicBool>,
}

impl DuplicateScanner {
    pub fn new(
        master_folder: impl Into<PathBuf>,
        compare_folder: impl Into<PathBuf>,
        delete_from: DeleteFrom,
        include_subfolders: bool,
        match_mode: MatchMode,
    ) -> Self {
        let master = absolutize(&master_folder.into());
        let compare = absolutize(&compare_folder.into());
        Self {
            master_folder: master,
            compare_folder: compare,
            delete_from,
            include_subfolders,
            match_mode,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.cancel_flag)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }

    pub fn run(&self, progress_cb: Option<ProgressCallback<'_>>) -> ScanResult {
        let (keep_folder, delete_folder, keep_label, delete_label) = match self.delete_from {
            DeleteFrom::B => (
                &self.master_folder,
                &self.compare_folder,
                "Folder A (Master)",
                "Folder B (Target)",
            ),
            DeleteFrom::A => (
                &self.compare_folder,
                &self.master_folder,
                "Folder B",
                "Folder A (Master)",
            ),
        };

        if let Some(cb) = progress_cb {
            cb(
                5,
                100,
                &format!("Indexing {keep_label} and {delete_label} in parallel..."),
            );
        }

        let (keep_files, delete_files) = rayon::join(
            || collect_files(keep_folder, self.include_subfolders, Some(&self.cancel_flag)),
            || collect_files(delete_folder, self.include_subfolders, Some(&self.cancel_flag)),
        );

        if self.is_cancelled() {
            return ScanResult {
                duplicates: Vec::new(),
                total_keep_files: 0,
                total_target_files: 0,
                total_duplicate_bytes: 0,
                cancelled: true,
            };
        }

        let total_keep_files = keep_files.len();
        let total_target_files = delete_files.len();

        if let Some(cb) = progress_cb {
            cb(
                20,
                100,
                &format!(
                    "Indexed {} files. Comparing...",
                    total_keep_files + total_target_files
                ),
            );
        }

        let duplicates = match self.match_mode {
            MatchMode::NameNoExt => self.run_name_no_ext_scan(&keep_files, &delete_files, progress_cb),
            MatchMode::ExactName => self.run_exact_name_scan(&keep_files, &delete_files, progress_cb),
            MatchMode::Content | MatchMode::ContentAndName => {
                self.run_content_scan(&keep_files, &delete_files, progress_cb)
            }
        };

        let cancelled = self.is_cancelled();
        let total_duplicate_bytes = duplicates.iter().map(|d| d.file_size).sum();

        ScanResult {
            duplicates,
            total_keep_files,
            total_target_files,
            total_duplicate_bytes,
            cancelled,
        }
    }

    fn run_name_no_ext_scan(
        &self,
        keep_files: &[CollectedFile],
        delete_files: &[CollectedFile],
        progress_cb: Option<ProgressCallback<'_>>,
    ) -> Vec<DuplicateItem> {
        let mut keep_stem_map: HashMap<String, Vec<(&CollectedFile, String)>> = HashMap::new();
        for kf in keep_files {
            let stem = get_file_stem(&kf.name);
            if stem.is_empty() {
                continue;
            }
            keep_stem_map
                .entry(stem)
                .or_default()
                .push((kf, normalize_path_key(&kf.path)));
        }

        let mut duplicates = Vec::new();
        let total_delete = delete_files.len();
        let mut item_id = 1usize;

        for (idx, df) in delete_files.iter().enumerate() {
            if self.is_cancelled() {
                break;
            }
            if let Some(cb) = progress_cb {
                if total_delete > 0 && (idx % 100 == 0 || idx == total_delete - 1) {
                    let pct = 20 + ((idx * 75) / total_delete) as u32;
                    cb(
                        pct,
                        100,
                        &format!("Comparing filenames ({}/{}): {}", idx + 1, total_delete, df.name),
                    );
                }
            }

            let del_stem = get_file_stem(&df.name);
            if let Some(candidates) = keep_stem_map.get(&del_stem) {
                let del_key = normalize_path_key(&df.path);
                if let Some((matched_keep, _)) = candidates.iter().find(|(_, k)| k != &del_key) {
                    duplicates.push(DuplicateItem {
                        id: item_id,
                        target_path: df.path.clone(),
                        master_path: matched_keep.path.clone(),
                        file_name: df.name.clone(),
                        file_size: df.size,
                        size_str: format_size(df.size),
                        hash_val: "filename_stem_match".to_string(),
                        checked: true,
                    });
                    item_id += 1;
                }
            }
        }

        if let Some(cb) = progress_cb {
            if !self.is_cancelled() {
                let total_size: u64 = duplicates.iter().map(|d| d.file_size).sum();
                cb(
                    100,
                    100,
                    &format!(
                        "Scan finished: Found {} duplicates ({}).",
                        duplicates.len(),
                        format_size(total_size)
                    ),
                );
            }
        }

        duplicates
    }

    fn run_exact_name_scan(
        &self,
        keep_files: &[CollectedFile],
        delete_files: &[CollectedFile],
        progress_cb: Option<ProgressCallback<'_>>,
    ) -> Vec<DuplicateItem> {
        let mut keep_name_map: HashMap<String, Vec<(&CollectedFile, String)>> = HashMap::new();
        for kf in keep_files {
            keep_name_map
                .entry(kf.name.to_lowercase())
                .or_default()
                .push((kf, normalize_path_key(&kf.path)));
        }

        let mut duplicates = Vec::new();
        let total_delete = delete_files.len();
        let mut item_id = 1usize;

        for (idx, df) in delete_files.iter().enumerate() {
            if self.is_cancelled() {
                break;
            }
            if let Some(cb) = progress_cb {
                if total_delete > 0 && (idx % 100 == 0 || idx == total_delete - 1) {
                    let pct = 20 + ((idx * 75) / total_delete) as u32;
                    cb(
                        pct,
                        100,
                        &format!(
                            "Comparing exact names ({}/{}): {}",
                            idx + 1,
                            total_delete,
                            df.name
                        ),
                    );
                }
            }

            let name_lower = df.name.to_lowercase();
            if let Some(candidates) = keep_name_map.get(&name_lower) {
                let del_key = normalize_path_key(&df.path);
                if let Some((matched_keep, _)) = candidates.iter().find(|(_, k)| k != &del_key) {
                    duplicates.push(DuplicateItem {
                        id: item_id,
                        target_path: df.path.clone(),
                        master_path: matched_keep.path.clone(),
                        file_name: df.name.clone(),
                        file_size: df.size,
                        size_str: format_size(df.size),
                        hash_val: "exact_filename_match".to_string(),
                        checked: true,
                    });
                    item_id += 1;
                }
            }
        }

        if let Some(cb) = progress_cb {
            if !self.is_cancelled() {
                let total_size: u64 = duplicates.iter().map(|d| d.file_size).sum();
                cb(
                    100,
                    100,
                    &format!(
                        "Scan finished: Found {} duplicates ({}).",
                        duplicates.len(),
                        format_size(total_size)
                    ),
                );
            }
        }

        duplicates
    }

    fn run_content_scan(
        &self,
        keep_files: &[CollectedFile],
        delete_files: &[CollectedFile],
        progress_cb: Option<ProgressCallback<'_>>,
    ) -> Vec<DuplicateItem> {
        let mut keep_size_map: HashMap<u64, Vec<(&CollectedFile, String)>> = HashMap::new();
        for kf in keep_files {
            keep_size_map
                .entry(kf.size)
                .or_default()
                .push((kf, normalize_path_key(&kf.path)));
        }

        let mut candidates: Vec<(&CollectedFile, Vec<&CollectedFile>)> = Vec::new();
        for df in delete_files {
            if let Some(same_size_keeps) = keep_size_map.get(&df.size) {
                let del_key = normalize_path_key(&df.path);
                let df_name_lower = df.name.to_lowercase();
                let matching_keeps: Vec<&CollectedFile> = same_size_keeps
                    .iter()
                    .filter(|(kf, k_key)| {
                        k_key != &del_key
                            && (self.match_mode != MatchMode::ContentAndName
                                || kf.name.to_lowercase() == df_name_lower)
                    })
                    .map(|(kf, _)| *kf)
                    .collect();
                if !matching_keeps.is_empty() {
                    candidates.push((df, matching_keeps));
                }
            }
        }

        let total_candidates = candidates.len();
        if total_candidates == 0 {
            if let Some(cb) = progress_cb {
                cb(100, 100, "Scan complete: No duplicate candidates found.");
            }
            return Vec::new();
        }

        if let Some(cb) = progress_cb {
            cb(
                25,
                100,
                &format!("Comparing {total_candidates} candidate files with matching sizes..."),
            );
        }

        let keep_hash_cache: Mutex<HashMap<PathBuf, KeepHashEntry>> = Mutex::new(HashMap::new());
        let completed_count = AtomicUsize::new(0);

        let get_keep_partial = |path: &Path| -> Option<String> {
            if let Ok(cache) = keep_hash_cache.lock() {
                if let Some(entry) = cache.get(path) {
                    if let Some(ref p) = entry.partial {
                        return Some(p.clone());
                    }
                }
            }
            let ph = calculate_partial_hash(path)?;
            if let Ok(mut cache) = keep_hash_cache.lock() {
                cache
                    .entry(path.to_path_buf())
                    .or_default()
                    .partial = Some(ph.clone());
            }
            Some(ph)
        };

        let get_keep_full = |path: &Path| -> Option<String> {
            if let Ok(cache) = keep_hash_cache.lock() {
                if let Some(entry) = cache.get(path) {
                    if let Some(ref f) = entry.full {
                        return Some(f.clone());
                    }
                }
            }
            let fh = calculate_full_hash(path, Some(&self.cancel_flag))?;
            if let Ok(mut cache) = keep_hash_cache.lock() {
                cache
                    .entry(path.to_path_buf())
                    .or_default()
                    .full = Some(fh.clone());
            }
            Some(fh)
        };

        let matched: Vec<Option<(PathBuf, PathBuf, String, u64, String)>> = candidates
            .par_iter()
            .map(|(df, keep_list)| {
                if self.is_cancelled() {
                    return None;
                }

                let res = (|| {
                    if df.size == 0 {
                        return Some((
                            df.path.clone(),
                            keep_list[0].path.clone(),
                            df.name.clone(),
                            0u64,
                            "empty_file".to_string(),
                        ));
                    }

                    let del_partial = calculate_partial_hash(&df.path)?;
                    let mut matching_partial_keeps = Vec::new();
                    for kf in keep_list {
                        if self.is_cancelled() {
                            return None;
                        }
                        if get_keep_partial(&kf.path).as_deref() == Some(del_partial.as_str()) {
                            matching_partial_keeps.push(&kf.path);
                        }
                    }

                    if matching_partial_keeps.is_empty() {
                        return None;
                    }

                    if df.size <= PARTIAL_READ_SIZE as u64 {
                        return Some((
                            df.path.clone(),
                            matching_partial_keeps[0].clone(),
                            df.name.clone(),
                            df.size,
                            del_partial,
                        ));
                    }

                    let del_full = calculate_full_hash(&df.path, Some(&self.cancel_flag))?;
                    if self.is_cancelled() {
                        return None;
                    }

                    for kp in matching_partial_keeps {
                        if get_keep_full(kp).as_deref() == Some(del_full.as_str()) {
                            return Some((
                                df.path.clone(),
                                kp.clone(),
                                df.name.clone(),
                                df.size,
                                del_full,
                            ));
                        }
                    }
                    None
                })();

                let done = completed_count.fetch_add(1, Ordering::Relaxed) + 1;
                if let Some(cb) = progress_cb {
                    if done % 50 == 0 || done == total_candidates {
                        let pct = 25 + ((done * 70) / total_candidates) as u32;
                        cb(
                            pct,
                            100,
                            &format!("Scanning content ({done}/{total_candidates})..."),
                        );
                    }
                }

                res
            })
            .collect();

        let mut duplicates = Vec::new();
        let mut item_id = 1usize;
        for entry in matched.into_iter().flatten() {
            let (target_path, master_path, file_name, file_size, hash_val) = entry;
            duplicates.push(DuplicateItem {
                id: item_id,
                target_path,
                master_path,
                file_name,
                file_size,
                size_str: format_size(file_size),
                hash_val,
                checked: true,
            });
            item_id += 1;
        }

        if let Some(cb) = progress_cb {
            if !self.is_cancelled() {
                let total_size: u64 = duplicates.iter().map(|d| d.file_size).sum();
                cb(
                    100,
                    100,
                    &format!(
                        "Scan finished: Found {} duplicates ({}).",
                        duplicates.len(),
                        format_size(total_size)
                    ),
                );
            }
        }

        duplicates
    }
}

fn absolutize(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}
