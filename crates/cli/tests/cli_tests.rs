use std::fs;
use std::process::ExitCode;

use duplicate_nuker_cli::run_with_args;
use tempfile::TempDir;

#[test]
fn test_cli_scan_and_nuke_dry_run_and_yes() {
    let temp = TempDir::new().unwrap();
    let master = temp.path().join("master");
    let target = temp.path().join("target");
    let target_sub = target.join("sub");
    fs::create_dir_all(&master).unwrap();
    fs::create_dir_all(&target_sub).unwrap();

    fs::write(master.join("a.txt"), b"hello duplicate world").unwrap();
    fs::write(target_sub.join("a_copy.txt"), b"hello duplicate world").unwrap();
    fs::write(target.join("unique.txt"), b"brand new file").unwrap();

    // 1. Scan
    let code = run_with_args([
        "duplicate-nuker-cli",
        "scan",
        "--json",
        master.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(code, ExitCode::SUCCESS);

    // 2. Dry-run nuke should leave duplicate intact
    let code = run_with_args([
        "duplicate-nuker-cli",
        "nuke",
        "--dry-run",
        "--quiet",
        master.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(target_sub.join("a_copy.txt").exists());

    // 3. Real nuke with --permanent --clean-empty --yes
    let code = run_with_args([
        "duplicate-nuker-cli",
        "nuke",
        "--permanent",
        "--clean-empty",
        "--yes",
        "--quiet",
        master.to_str().unwrap(),
        target.to_str().unwrap(),
    ]);
    assert_eq!(code, ExitCode::SUCCESS);
    assert!(!target_sub.join("a_copy.txt").exists());
    assert!(!target_sub.exists());
    assert!(target.join("unique.txt").exists());
    assert!(master.join("a.txt").exists());
}
