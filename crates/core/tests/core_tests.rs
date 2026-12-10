use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

use duplicate_nuker_core::{
    delete_file_robust, format_size, get_file_stem, remove_empty_folders, DeleteFrom,
    DeleteOptions, DuplicateDeleter, DuplicateScanner, MatchMode,
};
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    folder_a: PathBuf,
    folder_b: PathBuf,
    sub_a: PathBuf,
    sub_b: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::Builder::new()
            .prefix("nuker_test_")
            .tempdir()
            .unwrap();
        let folder_a = temp.path().join("master_library");
        let folder_b = temp.path().join("incoming_files");
        let sub_a = folder_a.join("rock");
        let sub_b = folder_b.join("new_downloads");
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();

        // Master Folder A
        fs::write(
            folder_a.join("song1.mp3"),
            b"AUDIO_DATA_FOR_SONG_1".repeat(500),
        )
        .unwrap();
        fs::write(
            sub_a.join("song2.flac"),
            b"HIGH_RES_FLAC_DATA_FOR_SONG_2".repeat(1000),
        )
        .unwrap();
        fs::write(
            folder_a.join("master_exclusive.mp3"),
            b"MASTER_ONLY_UNIQUE_CONTENT",
        )
        .unwrap();

        // Target Folder B
        fs::write(
            folder_b.join("song1.mp3"),
            b"AUDIO_DATA_FOR_SONG_1".repeat(500),
        )
        .unwrap();
        fs::write(
            sub_b.join("track_02_renamed.flac"),
            b"HIGH_RES_FLAC_DATA_FOR_SONG_2".repeat(1000),
        )
        .unwrap();
        fs::write(
            folder_b.join("song2.mp3"),
            b"COMPRESSED_MP3_DATA_DIFFERENT_HASH",
        )
        .unwrap();
        fs::write(
            folder_b.join("brand_new_song.mp3"),
            b"BRAND_NEW_TRACK_NEVER_SEEN_BEFORE",
        )
        .unwrap();

        Self {
            _temp: temp,
            folder_a,
            folder_b,
            sub_a,
            sub_b,
        }
    }
}

#[test]
fn test_format_size() {
    assert_eq!(format_size(500), "500 B");
    assert_eq!(format_size(2048), "2.0 KB");
    assert_eq!(format_size(1_048_576 * 5), "5.00 MB");
}

#[test]
fn test_get_file_stem() {
    assert_eq!(get_file_stem("Song.mp3"), "song");
    assert_eq!(get_file_stem("a.b.c"), "a.b");
    assert_eq!(get_file_stem(".gitignore"), ".gitignore");
    assert_eq!(get_file_stem("noext"), "noext");
}

#[test]
fn test_scan_content_duplicates() {
    let fx = Fixture::new();
    let scanner = DuplicateScanner::new(
        &fx.folder_a,
        &fx.folder_b,
        DeleteFrom::B,
        true,
        MatchMode::Content,
    );
    let res = scanner.run(None);
    assert_eq!(res.duplicates.len(), 2);
    let names: Vec<&str> = res.duplicates.iter().map(|d| d.file_name.as_str()).collect();
    assert!(names.contains(&"song1.mp3"));
    assert!(names.contains(&"track_02_renamed.flac"));
    assert!(!names.contains(&"song2.mp3"));
    assert!(!names.contains(&"brand_new_song.mp3"));
}

#[test]
fn test_scan_name_ignore_extension() {
    let fx = Fixture::new();
    let scanner = DuplicateScanner::new(
        &fx.folder_a,
        &fx.folder_b,
        DeleteFrom::B,
        true,
        MatchMode::NameNoExt,
    );
    let res = scanner.run(None);
    assert_eq!(res.duplicates.len(), 2);
    let names: Vec<&str> = res.duplicates.iter().map(|d| d.file_name.as_str()).collect();
    assert!(names.contains(&"song1.mp3"));
    assert!(names.contains(&"song2.mp3"));
    assert!(!names.contains(&"track_02_renamed.flac"));
    assert!(!names.contains(&"brand_new_song.mp3"));
}

#[test]
fn test_scan_exact_name() {
    let fx = Fixture::new();
    let scanner = DuplicateScanner::new(
        &fx.folder_a,
        &fx.folder_b,
        DeleteFrom::B,
        true,
        MatchMode::ExactName,
    );
    let res = scanner.run(None);
    assert_eq!(res.duplicates.len(), 1);
    assert_eq!(res.duplicates[0].file_name, "song1.mp3");
}

#[test]
fn test_scan_content_and_exact_name() {
    let fx = Fixture::new();
    let scanner = DuplicateScanner::new(
        &fx.folder_a,
        &fx.folder_b,
        DeleteFrom::B,
        true,
        MatchMode::ContentAndName,
    );
    let res = scanner.run(None);
    assert_eq!(res.duplicates.len(), 1);
    assert_eq!(res.duplicates[0].file_name, "song1.mp3");
}

#[test]
fn test_deletion_robust_permanent() {
    let fx = Fixture::new();
    let test_file = fx.folder_b.join("test_perm.mp3");
    fs::write(&test_file, b"temporary data perm").unwrap();
    assert!(test_file.exists());

    let outcome = delete_file_robust(
        &test_file,
        DeleteOptions {
            use_recycle_bin: false,
            force_unlock_in_use: true,
        },
    );
    assert!(outcome.deleted, "{}", outcome.message);
    assert!(!test_file.exists());
}

#[test]
fn test_deletion_robust_readonly_and_special_chars() {
    let fx = Fixture::new();
    let test_file = fx.folder_b.join("Song (2024) [Remix] #1 & Café.mp3");
    {
        let mut f = File::create(&test_file).unwrap();
        f.write_all(b"complex name data").unwrap();
    }
    let mut perms = fs::metadata(&test_file).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&test_file, perms).unwrap();

    let outcome = delete_file_robust(
        &test_file,
        DeleteOptions {
            use_recycle_bin: false,
            force_unlock_in_use: true,
        },
    );
    assert!(outcome.deleted, "{}", outcome.message);
    assert!(!test_file.exists());
}

#[test]
fn test_deletion_and_retention() {
    let fx = Fixture::new();
    let scanner = DuplicateScanner::new(
        &fx.folder_a,
        &fx.folder_b,
        DeleteFrom::B,
        true,
        MatchMode::Content,
    );
    let scan_res = scanner.run(None);
    assert_eq!(scan_res.duplicates.len(), 2);

    let deleter = DuplicateDeleter::new(
        scan_res.duplicates,
        DeleteOptions {
            use_recycle_bin: false,
            force_unlock_in_use: true,
        },
        true,
        Some(fx.folder_b.clone()),
        4,
    );
    let report = deleter.run(None);

    assert_eq!(report.deleted_count, 2);
    assert_eq!(report.failed_count, 0);
    assert!(report.errors.is_empty());
    assert!((report.percent_deleted - 50.0).abs() < 0.01);

    // Master untouched
    assert!(fx.folder_a.join("song1.mp3").exists());
    assert!(fx.sub_a.join("song2.flac").exists());
    assert!(fx.folder_a.join("master_exclusive.mp3").exists());

    // Duplicates gone
    assert!(!fx.folder_b.join("song1.mp3").exists());
    assert!(!fx.sub_b.join("track_02_renamed.flac").exists());
    // Empty subdir cleaned
    assert!(!fx.sub_b.exists());

    // Unique files in Folder B preserved
    assert!(fx.folder_b.join("brand_new_song.mp3").exists());
    assert!(fx.folder_b.join("song2.mp3").exists());
}

#[test]
fn test_empty_dir_removal() {
    let fx = Fixture::new();
    let empty_dir = fx.folder_b.join("totally_empty_folder");
    fs::create_dir_all(&empty_dir).unwrap();
    assert!(empty_dir.exists());

    let removed = remove_empty_folders(&fx.folder_b);
    assert!(removed >= 1);
    assert!(!empty_dir.exists());
}

#[cfg(windows)]
#[test]
fn test_windows_posix_delete_when_opened_with_share_delete() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};

    let fx = Fixture::new();
    let locked_file = fx.folder_b.join("in_use_share_delete.tmp");
    fs::write(&locked_file, b"in use content").unwrap();

    // Hold an open read handle with FILE_SHARE_DELETE (typical of Defender / Explorer / Search Indexer)
    let _open_handle = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
        .open(&locked_file)
        .unwrap();

    let outcome = delete_file_robust(
        &locked_file,
        DeleteOptions {
            use_recycle_bin: false,
            force_unlock_in_use: true,
        },
    );
    assert!(outcome.deleted, "Expected POSIX delete to succeed: {}", outcome.message);
    assert!(!locked_file.exists());
}
