//! Shared CLI parser and runner for Duplicate Nuker.

use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand, ValueEnum};
use duplicate_nuker_core::logging;
use duplicate_nuker_core::{
    format_percent, format_size, DeleteFrom, DeleteOptions, DeleteReport, DuplicateDeleter,
    DuplicateScanner, MatchMode,
};
use serde::Serialize;

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliMatchMode {
    /// Content only (SHA-256 hash - byte-for-byte exact)
    Content,
    /// Filename only, ignoring extension (e.g. Song.mp3 == Song.flac)
    NameNoExt,
    /// Exact filename (name + extension)
    NameExact,
    /// Content AND exact filename
    ContentAndName,
}

impl From<CliMatchMode> for MatchMode {
    fn from(m: CliMatchMode) -> Self {
        match m {
            CliMatchMode::Content => MatchMode::Content,
            CliMatchMode::NameNoExt => MatchMode::NameNoExt,
            CliMatchMode::NameExact => MatchMode::ExactName,
            CliMatchMode::ContentAndName => MatchMode::ContentAndName,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum CliDeleteFrom {
    A,
    B,
}

impl From<CliDeleteFrom> for DeleteFrom {
    fn from(d: CliDeleteFrom) -> Self {
        match d {
            CliDeleteFrom::A => DeleteFrom::A,
            CliDeleteFrom::B => DeleteFrom::B,
        }
    }
}

#[derive(Debug, Args)]
pub struct CommonScanArgs {
    /// Master Folder (Folder A)
    pub master: PathBuf,
    /// Target Folder (Folder B)
    pub target: PathBuf,

    /// Which folder to delete duplicates from ('b' keeps Master Folder A untouched)
    #[arg(long, value_enum, default_value_t = CliDeleteFrom::B)]
    pub delete_from: CliDeleteFrom,

    /// Comparison mode
    #[arg(short = 'm', long, value_enum, default_value_t = CliMatchMode::Content)]
    pub mode: CliMatchMode,

    /// Do not recurse into subdirectories
    #[arg(long)]
    pub no_subfolders: bool,

    /// Output JSON instead of human-readable text
    #[arg(long)]
    pub json: bool,

    /// Suppress non-essential progress output
    #[arg(short = 'q', long)]
    pub quiet: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "duplicate-nuker-cli",
    version,
    about = "Fast, cross-platform duplicate file scanner and remover"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Scan two directories and list duplicate files without deleting anything
    Scan(CommonScanArgs),

    /// Scan and delete duplicate files from the chosen folder
    #[command(visible_alias = "delete")]
    Nuke {
        #[command(flatten)]
        scan: CommonScanArgs,

        /// Permanently delete files instead of sending them to the Recycle Bin / Trash
        #[arg(long)]
        permanent: bool,

        /// Remove empty subfolders left behind after duplicate deletion
        #[arg(long)]
        clean_empty: bool,

        /// Attempt to unlock/bypass in-use file locks and ACL restrictions on Windows (enabled by default)
        #[arg(long, default_value_t = true, action = clap::ArgAction::SetTrue)]
        force: bool,

        /// Disable forced unlock/reboot scheduling on Windows
        #[arg(long)]
        no_force: bool,

        /// Show what would be deleted without actually deleting any files
        #[arg(long)]
        dry_run: bool,

        /// Skip confirmation prompt and delete immediately
        #[arg(short = 'y', long)]
        yes: bool,
    },
}

#[derive(Serialize)]
struct JsonScanOutput {
    master: PathBuf,
    target: PathBuf,
    delete_from: DeleteFrom,
    match_mode: MatchMode,
    total_keep_files: usize,
    total_target_files: usize,
    duplicate_count: usize,
    total_duplicate_bytes: u64,
    total_duplicate_size: String,
    duplicates: Vec<duplicate_nuker_core::DuplicateItem>,
}

#[derive(Serialize)]
struct JsonNukeOutput {
    dry_run: bool,
    duplicate_count: usize,
    report: Option<DeleteReport>,
}

pub fn run_from_env() -> ExitCode {
    run_with_args(std::env::args_os())
}

pub fn run_with_args<I, T>(args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    logging::init_logging(false);
    let cli = match Cli::try_parse_from(args) {
        Ok(c) => c,
        Err(e) => {
            let code = if e.use_stderr() {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            };
            let _ = e.print();
            return code;
        }
    };

    match cli.command {
        Commands::Scan(args) => run_scan(args),
        Commands::Nuke {
            scan,
            permanent,
            clean_empty,
            force,
            no_force,
            dry_run,
            yes,
        } => {
            let effective_force = force && !no_force;
            run_nuke(scan, permanent, clean_empty, effective_force, dry_run, yes)
        }
    }
}

fn validate_folders(master: &Path, target: &Path) -> Result<(), String> {
    if !master.is_dir() {
        return Err(format!(
            "Master folder does not exist or is not a directory: {}",
            master.display()
        ));
    }
    if !target.is_dir() {
        return Err(format!(
            "Target folder does not exist or is not a directory: {}",
            target.display()
        ));
    }
    let m_abs = std::fs::canonicalize(master).unwrap_or_else(|_| master.to_path_buf());
    let t_abs = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    if m_abs == t_abs {
        return Err("Master Folder and Target Folder cannot be the same directory.".to_string());
    }
    Ok(())
}

fn run_scan(args: CommonScanArgs) -> ExitCode {
    if let Err(err) = validate_folders(&args.master, &args.target) {
        eprintln!("Error: {err}");
        return ExitCode::from(1);
    }

    let delete_from: DeleteFrom = args.delete_from.into();
    let match_mode: MatchMode = args.mode.into();
    let include_subfolders = !args.no_subfolders;

    let scanner = DuplicateScanner::new(
        &args.master,
        &args.target,
        delete_from,
        include_subfolders,
        match_mode,
    );

    let show_progress = !args.quiet && !args.json;
    let progress_cb = |pct: u32, _max: u32, msg: &str| {
        if show_progress {
            eprintln!("[{pct:3}%] {msg}");
        }
    };

    let res = scanner.run(if show_progress {
        Some(&progress_cb)
    } else {
        None
    });

    if args.json {
        let out = JsonScanOutput {
            master: scanner.master_folder.clone(),
            target: scanner.compare_folder.clone(),
            delete_from,
            match_mode,
            total_keep_files: res.total_keep_files,
            total_target_files: res.total_target_files,
            duplicate_count: res.duplicates.len(),
            total_duplicate_bytes: res.total_duplicate_bytes,
            total_duplicate_size: format_size(res.total_duplicate_bytes),
            duplicates: res.duplicates,
        };
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
        return ExitCode::SUCCESS;
    }

    if res.duplicates.is_empty() {
        println!("No duplicate files found.");
        return ExitCode::SUCCESS;
    }

    println!(
        "Found {} duplicate file(s) ({}):",
        res.duplicates.len(),
        format_size(res.total_duplicate_bytes)
    );
    for item in &res.duplicates {
        println!(
            "  [{}] {} ({}) -> matches {}",
            item.id,
            item.target_path.display(),
            item.size_str,
            item.master_path.display()
        );
    }

    ExitCode::SUCCESS
}

fn run_nuke(
    args: CommonScanArgs,
    permanent: bool,
    clean_empty: bool,
    force_unlock: bool,
    dry_run: bool,
    yes: bool,
) -> ExitCode {
    if let Err(err) = validate_folders(&args.master, &args.target) {
        eprintln!("Error: {err}");
        return ExitCode::from(1);
    }

    let delete_from: DeleteFrom = args.delete_from.into();
    let match_mode: MatchMode = args.mode.into();
    let include_subfolders = !args.no_subfolders;

    let scanner = DuplicateScanner::new(
        &args.master,
        &args.target,
        delete_from,
        include_subfolders,
        match_mode,
    );

    let show_progress = !args.quiet && !args.json;
    let progress_cb = |pct: u32, _max: u32, msg: &str| {
        if show_progress {
            eprintln!("[{pct:3}%] {msg}");
        }
    };

    let scan_res = scanner.run(if show_progress {
        Some(&progress_cb)
    } else {
        None
    });

    if scan_res.duplicates.is_empty() {
        if args.json {
            let out = JsonNukeOutput {
                dry_run,
                duplicate_count: 0,
                report: None,
            };
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        } else {
            println!("No duplicate files found. Nothing to delete.");
        }
        return ExitCode::SUCCESS;
    }

    if dry_run {
        if args.json {
            let out = JsonNukeOutput {
                dry_run: true,
                duplicate_count: scan_res.duplicates.len(),
                report: None,
            };
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        } else {
            println!(
                "[Dry Run] Would delete {} duplicate file(s) ({}):",
                scan_res.duplicates.len(),
                format_size(scan_res.total_duplicate_bytes)
            );
            for item in &scan_res.duplicates {
                println!("  - {} ({})", item.target_path.display(), item.size_str);
            }
        }
        return ExitCode::SUCCESS;
    }

    if !yes {
        let dest_label = if permanent {
            "PERMANENT DELETION (cannot be undone)"
        } else {
            "Recycle Bin / Trash"
        };
        eprint!(
            "Delete {} duplicate file(s) ({}) via {}? [y/N]: ",
            scan_res.duplicates.len(),
            format_size(scan_res.total_duplicate_bytes),
            dest_label
        );
        let _ = io::stderr().flush();
        let mut line = String::new();
        if io::stdin().lock().read_line(&mut line).is_err() {
            eprintln!("Aborted.");
            return ExitCode::from(1);
        }
        let answer = line.trim().to_lowercase();
        if answer != "y" && answer != "yes" {
            println!("Deletion cancelled.");
            return ExitCode::SUCCESS;
        }
    }

    let target_base_dir = match delete_from {
        DeleteFrom::B => scanner.compare_folder.clone(),
        DeleteFrom::A => scanner.master_folder.clone(),
    };
    let count = scan_res.duplicates.len();

    let deleter = DuplicateDeleter::new(
        scan_res.duplicates,
        DeleteOptions {
            use_recycle_bin: !permanent,
            force_unlock_in_use: force_unlock,
        },
        clean_empty,
        Some(target_base_dir),
        scan_res.total_target_files,
    );

    let report = deleter.run(if show_progress {
        Some(&progress_cb)
    } else {
        None
    });

    if args.json {
        let out = JsonNukeOutput {
            dry_run: false,
            duplicate_count: count,
            report: Some(report.clone()),
        };
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    } else {
        let (pct_str, _) = format_percent(report.percent_deleted);
        println!(
            "Deleted {} file(s) ({} of folder contents, {} reclaimed).",
            report.deleted_count,
            pct_str,
            format_size(report.freed_bytes)
        );
        if report.removed_empty_dirs > 0 {
            println!("Removed {} empty subfolder(s).", report.removed_empty_dirs);
        }
        if report.failed_count > 0 {
            eprintln!("Failed to delete {} file(s):", report.failed_count);
            for err in &report.errors {
                eprintln!("  - {}: {}", err.path.display(), err.message);
            }
        }
        #[cfg(target_os = "macos")]
        if report.needs_macos_permission_help {
            eprintln!("\n{}", duplicate_nuker_core::deleter_macos::MACOS_PERMISSION_HELP_CLI);
        }
    }

    if report.failed_count > 0 {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
