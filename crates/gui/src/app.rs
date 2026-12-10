//! Native cross-platform GUI for Duplicate Nuker built with wxDragon (wxWidgets).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::thread;

use duplicate_nuker_core::{
    collect_files, format_percent, format_size, DeleteErrorKind, DeleteFrom, DeleteOptions,
    DeleteReport, DuplicateDeleter, DuplicateItem, DuplicateScanner, MatchMode, ScanResult,
};
use wxdragon::prelude::*;

use crate::accessibility;
use crate::platform;

// Menu & Action IDs
const ID_BROWSE_A: Id = ID_HIGHEST + 1;
const ID_BROWSE_B: Id = ID_HIGHEST + 2;
const ID_SWAP_FOLDERS: Id = ID_HIGHEST + 3;
const ID_SCAN: Id = ID_HIGHEST + 4;
const ID_CANCEL_OP: Id = ID_HIGHEST + 5;
const ID_NUKE: Id = ID_HIGHEST + 6;
const ID_SELECT_ALL: Id = ID_HIGHEST + 7;
const ID_DESELECT_ALL: Id = ID_HIGHEST + 8;
const ID_OPT_SUBFOLDERS: Id = ID_HIGHEST + 9;
const ID_OPT_RECYCLE: Id = ID_HIGHEST + 10;
const ID_OPT_CLEAN_EMPTY: Id = ID_HIGHEST + 11;
const ID_OPT_FORCE_UNLOCK: Id = ID_HIGHEST + 12;
const ID_OPT_SPEECH: Id = ID_HIGHEST + 13;
const ID_SHORTCUTS: Id = ID_HIGHEST + 14;
const ID_GUIDE: Id = ID_HIGHEST + 15;

// Context menu IDs
const ID_CTX_OPEN_TARGET: Id = ID_HIGHEST + 20;
const ID_CTX_OPEN_MASTER: Id = ID_HIGHEST + 21;
const ID_CTX_SELECT_ALL: Id = ID_HIGHEST + 22;
const ID_CTX_DESELECT_ALL: Id = ID_HIGHEST + 23;
const ID_CTX_DELETE: Id = ID_HIGHEST + 24;

#[derive(Clone)]
struct AppUi {
    frame: Frame,
    txt_folder_a: TextCtrl,
    txt_folder_b: TextCtrl,
    radio_delete_target: RadioBox,
    chk_subfolders: CheckBox,
    chk_recycle_bin: CheckBox,
    chk_clean_empty: CheckBox,
    combo_match_mode: Choice,
    btn_scan: Button,
    btn_cancel: Button,
    btn_nuke: Button,
    progress_bar: Gauge,
    lbl_status: StaticText,
    list_ctrl: ListCtrl,
    lbl_summary: StaticText,
}

struct AppState {
    ui: AppUi,
    duplicate_items: Vec<DuplicateItem>,
    active_cancel: Option<Arc<AtomicBool>>,
    is_busy: bool,
    suppress_list_events: bool,
    force_unlock_windows: bool,
    last_total_target_files: usize,
    // Keep one-shot greeting timer alive until fired/dropped
    _greeting_timer: Option<Timer<Frame>>,
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn with_state<F, R>(f: F) -> Option<R>
where
    F: FnOnce(&mut AppState) -> R,
{
    STATE.with(|cell| cell.borrow_mut().as_mut().map(f))
}

pub fn run_gui() {
    let _ = wxdragon::main(|app| {
        app.set_app_name("Duplicate Nuker");
        let _ = wxdragon::app::set_appearance(Appearance::System);

        let frame = Frame::builder()
            .with_title("Duplicate Nuker")
            .with_size(Size::new(940, 700))
            .build();
        frame.set_min_size(Size::new(720, 520));

        // Build MenuBar
        let file_menu = Menu::builder()
            .append_item(ID_BROWSE_A, "Browse &Master Folder (Folder A)...\tCtrl+1", "")
            .append_item(ID_BROWSE_B, "Browse &Target Folder (Folder B)...\tCtrl+2", "")
            .append_item(ID_SWAP_FOLDERS, "S&wap Master and Target Folders\tCtrl+W", "")
            .append_separator()
            .append_item(ID_EXIT, "E&xit\tAlt+F4", "")
            .build();

        let action_menu = Menu::builder()
            .append_item(ID_SCAN, "&Start Scan\tF5", "")
            .append_item(ID_CANCEL_OP, "&Cancel Operation\tEscape", "")
            .append_item(ID_NUKE, "&Delete Selected Duplicates\tCtrl+Shift+D", "")
            .append_separator()
            .append_item(ID_SELECT_ALL, "Select &All Files\tCtrl+A", "")
            .append_item(ID_DESELECT_ALL, "&Deselect All Files\tCtrl+U", "")
            .build();

        let mut options_builder = Menu::builder()
            .append_check_item(ID_OPT_SUBFOLDERS, "Include &Subfolders", "")
            .append_check_item(
                ID_OPT_RECYCLE,
                "Send to &Recycle Bin (Safe Undoable Deletion)",
                "",
            )
            .append_check_item(
                ID_OPT_CLEAN_EMPTY,
                "Delete &Empty Folders After Removal",
                "",
            );
        if cfg!(windows) {
            options_builder = options_builder.append_check_item(
                ID_OPT_FORCE_UNLOCK,
                "Force &Unlock Locked/In-Use Files (Windows)",
                "",
            );
        }
        let options_menu = options_builder
            .append_separator()
            .append_check_item(
                ID_OPT_SPEECH,
                "Enable &Screen Reader Speech Output",
                "",
            )
            .build();

        let help_menu = Menu::builder()
            .append_item(ID_SHORTCUTS, "&Keyboard Shortcuts\tF1", "")
            .append_item(ID_GUIDE, "Screen &Reader Guide", "")
            .append_separator()
            .append_item(ID_ABOUT, "&About Duplicate Nuker", "")
            .build();

        let menu_bar = MenuBar::builder()
            .append(file_menu, "&File")
            .append(action_menu, "&Actions")
            .append(options_menu, "&Options")
            .append(help_menu, "&Help")
            .build();

        menu_bar.check_item(ID_OPT_SUBFOLDERS, true);
        menu_bar.check_item(ID_OPT_RECYCLE, true);
        menu_bar.check_item(ID_OPT_CLEAN_EMPTY, false);
        if cfg!(windows) {
            menu_bar.check_item(ID_OPT_FORCE_UNLOCK, true);
        }
        menu_bar.check_item(ID_OPT_SPEECH, true);
        menu_bar.enable_item(ID_CANCEL_OP, false);
        menu_bar.enable_item(ID_NUKE, false);

        frame.set_menu_bar(menu_bar);

        // Panel & Controls
        let panel = Panel::builder(&frame).build();

        // 1. Folder Configuration Section
        let box_folders = StaticBox::builder(&panel)
            .with_label("1. Folder Configuration")
            .build();

        let lbl_folder_a = StaticText::builder(&box_folders)
            .with_label("&Master Folder (Folder A - Files to Keep):")
            .build();
        let txt_folder_a = TextCtrl::builder(&box_folders).build();
        txt_folder_a.set_accessibility_label("Master Folder (Folder A - Files to Keep)");
        let btn_browse_a = Button::builder(&box_folders)
            .with_label("Browse &Master...")
            .build();

        let lbl_folder_b = StaticText::builder(&box_folders)
            .with_label("&Target Folder (Folder B - Files to Compare):")
            .build();
        let txt_folder_b = TextCtrl::builder(&box_folders).build();
        txt_folder_b.set_accessibility_label("Target Folder (Folder B - Files to Compare)");
        let btn_browse_b = Button::builder(&box_folders)
            .with_label("Browse &Target...")
            .build();

        let btn_swap = Button::builder(&box_folders)
            .with_label("S&wap Folders (A <-> B)")
            .build();

        // 2. Deletion Target RadioBox
        let target_choices = [
            "Delete duplicates from Folder B (Target) — Keeps Master Folder A untouched (Recommended)",
            "Delete duplicates from Folder A (Master) — Keeps Folder B untouched",
        ];
        let radio_delete_target = RadioBox::builder(&panel, &target_choices)
            .with_label("2. Deletion Target (Which folder should duplicates be deleted from?)")
            .with_major_dimension(1)
            .with_style(RadioBoxStyle::SpecifyCols)
            .build();

        // 3. Options Section
        let box_options = StaticBox::builder(&panel)
            .with_label("3. Scan & Deletion Options")
            .build();

        let chk_subfolders = CheckBox::builder(&box_options)
            .with_label("Include &Subfolders in scan")
            .build();
        chk_subfolders.set_value(true);

        let chk_recycle_bin = CheckBox::builder(&box_options)
            .with_label("Send to &Recycle Bin (Safe Undoable Deletion)")
            .build();
        chk_recycle_bin.set_value(true);

        let chk_clean_empty = CheckBox::builder(&box_options)
            .with_label("Delete &Empty subfolders after duplicate removal")
            .build();
        chk_clean_empty.set_value(false);

        let lbl_match_mode = StaticText::builder(&box_options)
            .with_label("Match Mode:")
            .build();
        let combo_match_mode = Choice::builder(&box_options)
            .with_choices(vec![
                "Content only (SHA-256 Hash - Byte-for-byte exact)".to_string(),
                "Filename only, ignoring extension (e.g. Song.mp3 = Song.flac)".to_string(),
                "Exact Filename (Name + Extension)".to_string(),
                "Content AND Exact Filename".to_string(),
            ])
            .with_selection(Some(0))
            .build();
        combo_match_mode.set_accessibility_label("Match Mode");

        // Action Buttons
        let btn_scan = Button::builder(&panel)
            .with_label("&Scan for Duplicates (F5)")
            .build();
        btn_scan.set_default();

        let btn_cancel = Button::builder(&panel)
            .with_label("&Cancel (Esc)")
            .build();
        btn_cancel.enable(false);

        let btn_nuke = Button::builder(&panel)
            .with_label("&Delete Selected Duplicates (Delete)")
            .build();
        btn_nuke.enable(false);

        // Progress Bar & Status
        let progress_bar = Gauge::builder(&panel)
            .with_range(100)
            .with_style(GaugeStyle::Default | GaugeStyle::Smooth)
            .build();
        let lbl_status = StaticText::builder(&panel)
            .with_label("Ready. Select folders to begin.")
            .build();

        // 4. Results List Box
        let results_label = format!(
            "4. Duplicate Files Found (Ctrl+A: Select All, Delete: Remove Selected, Enter: Open in {})",
            platform::file_manager_name()
        );
        let box_results = StaticBox::builder(&panel)
            .with_label(&results_label)
            .build();

        let list_ctrl = ListCtrl::builder(&box_results)
            .with_style(ListCtrlStyle::Report)
            .build();
        list_ctrl.set_accessibility_label("Duplicate Files Found");
        list_ctrl.insert_column(0, "File Name", ListColumnFormat::Left, 200);
        list_ctrl.insert_column(1, "File Location (To Delete)", ListColumnFormat::Left, 320);
        list_ctrl.insert_column(2, "Size", ListColumnFormat::Left, 95);
        list_ctrl.insert_column(3, "Matching Master File", ListColumnFormat::Left, 320);

        let btn_select_all = Button::builder(&box_results)
            .with_label("Select &All (Ctrl+A)")
            .build();
        let btn_deselect_all = Button::builder(&box_results)
            .with_label("&Deselect All (Ctrl+U)")
            .build();
        let lbl_summary = StaticText::builder(&box_results)
            .with_label("0 duplicates found.")
            .build();

        // Layout Sizers
        let main_sizer = BoxSizer::builder(Orientation::Vertical).build();

        // 1. Folder Configuration Sizer
        let folder_box_sizer = StaticBoxSizerBuilder::new_with_box(&box_folders, Orientation::Vertical).build();
        let folder_grid = FlexGridSizer::builder(2, 3)
            .with_vgap(6)
            .with_hgap(8)
            .build();
        folder_grid.add_growable_col(1, 1);

        folder_grid.add(&lbl_folder_a, 0, SizerFlag::AlignCenterVertical, 0);
        folder_grid.add(&txt_folder_a, 1, SizerFlag::Expand | SizerFlag::AlignCenterVertical, 0);
        folder_grid.add(&btn_browse_a, 0, SizerFlag::AlignCenterVertical, 0);

        folder_grid.add(&lbl_folder_b, 0, SizerFlag::AlignCenterVertical, 0);
        folder_grid.add(&txt_folder_b, 1, SizerFlag::Expand | SizerFlag::AlignCenterVertical, 0);
        folder_grid.add(&btn_browse_b, 0, SizerFlag::AlignCenterVertical, 0);

        folder_box_sizer.add_sizer(&folder_grid, 0, SizerFlag::Expand | SizerFlag::All, 4);
        folder_box_sizer.add(&btn_swap, 0, SizerFlag::AlignRight | SizerFlag::Top | SizerFlag::Right, 4);
        main_sizer.add_sizer(&folder_box_sizer, 0, SizerFlag::Expand | SizerFlag::All, 6);

        // 2. Deletion Target
        main_sizer.add(
            &radio_delete_target,
            0,
            SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );

        // 3. Options Sizer
        let opt_box_sizer = StaticBoxSizerBuilder::new_with_box(&box_options, Orientation::Horizontal).build();
        opt_box_sizer.add(&chk_subfolders, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, 12);
        opt_box_sizer.add(&chk_recycle_bin, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, 12);
        opt_box_sizer.add(&chk_clean_empty, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, 12);
        opt_box_sizer.add(&lbl_match_mode, 0, SizerFlag::AlignCenterVertical | SizerFlag::Right, 4);
        opt_box_sizer.add(&combo_match_mode, 0, SizerFlag::AlignCenterVertical, 0);
        main_sizer.add_sizer(
            &opt_box_sizer,
            0,
            SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );

        // Action Buttons Sizer
        let btn_sizer = BoxSizer::builder(Orientation::Horizontal).build();
        btn_sizer.add(&btn_scan, 0, SizerFlag::Right, 8);
        btn_sizer.add(&btn_cancel, 0, SizerFlag::Right, 8);
        btn_sizer.add(&btn_nuke, 0, SizerFlag::Right, 8);
        main_sizer.add_sizer(
            &btn_sizer,
            0,
            SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );

        // Progress & Status
        main_sizer.add(
            &progress_bar,
            0,
            SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );
        main_sizer.add(
            &lbl_status,
            0,
            SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );

        // 4. Results List Box
        let results_box_sizer = StaticBoxSizerBuilder::new_with_box(&box_results, Orientation::Vertical).build();
        results_box_sizer.add(&list_ctrl, 1, SizerFlag::Expand | SizerFlag::All, 4);

        let list_btn_sizer = BoxSizer::builder(Orientation::Horizontal).build();
        list_btn_sizer.add(&btn_select_all, 0, SizerFlag::Right, 6);
        list_btn_sizer.add(&btn_deselect_all, 0, SizerFlag::Right, 12);
        list_btn_sizer.add(&lbl_summary, 0, SizerFlag::AlignCenterVertical, 0);
        results_box_sizer.add_sizer(
            &list_btn_sizer,
            0,
            SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            4,
        );

        main_sizer.add_sizer(
            &results_box_sizer,
            1,
            SizerFlag::Expand | SizerFlag::Left | SizerFlag::Right | SizerFlag::Bottom,
            6,
        );

        panel.set_sizer(main_sizer, true);

        // Greeting timer (600ms after launch, matching original gui.py)
        let greeting_timer = Timer::new(&frame);
        greeting_timer.on_tick(|_| {
            accessibility::announce(
                "Duplicate Nuker ready. Master Folder and Target Folder selection fields are available. Press Tab to navigate, or Alt+M to browse Master Folder.",
                true,
            );
        });
        greeting_timer.start(600, true);

        let ui = AppUi {
            frame,
            txt_folder_a,
            txt_folder_b,
            radio_delete_target,
            chk_subfolders,
            chk_recycle_bin,
            chk_clean_empty,
            combo_match_mode,
            btn_scan,
            btn_cancel,
            btn_nuke,
            progress_bar,
            lbl_status,
            list_ctrl,
            lbl_summary,
        };

        STATE.with(|cell| {
            *cell.borrow_mut() = Some(AppState {
                ui: ui.clone(),
                duplicate_items: Vec::new(),
                active_cancel: None,
                is_busy: false,
                suppress_list_events: false,
                force_unlock_windows: true,
                last_total_target_files: 0,
                _greeting_timer: Some(greeting_timer),
            });
        });

        // Bind widget events
        btn_browse_a.on_click(|_| on_browse_folder_a());
        btn_browse_b.on_click(|_| on_browse_folder_b());
        btn_swap.on_click(|_| on_swap_folders());
        btn_scan.on_click(|_| on_start_scan());
        btn_cancel.on_click(|_| on_cancel());
        btn_nuke.on_click(|_| on_nuke_duplicates());
        btn_select_all.on_click(|_| select_all_items(true));
        btn_deselect_all.on_click(|_| select_all_items(false));

        chk_subfolders.on_toggled(|_| {
            with_state(|s| {
                if let Some(mb) = s.ui.frame.get_menu_bar() {
                    mb.check_item(ID_OPT_SUBFOLDERS, s.ui.chk_subfolders.is_checked());
                }
            });
        });
        chk_recycle_bin.on_toggled(|_| {
            with_state(|s| {
                if let Some(mb) = s.ui.frame.get_menu_bar() {
                    mb.check_item(ID_OPT_RECYCLE, s.ui.chk_recycle_bin.is_checked());
                }
            });
        });
        chk_clean_empty.on_toggled(|_| {
            with_state(|s| {
                if let Some(mb) = s.ui.frame.get_menu_bar() {
                    mb.check_item(ID_OPT_CLEAN_EMPTY, s.ui.chk_clean_empty.is_checked());
                }
            });
        });

        radio_delete_target.on_selected(|_| {
            with_state(|s| {
                if s.ui.radio_delete_target.get_selection() == 0 {
                    accessibility::announce(
                        "Selected: Delete duplicates from Folder B, keeping Master Folder A.",
                        true,
                    );
                } else {
                    accessibility::announce(
                        "Selected: Delete duplicates from Folder A, keeping Folder B.",
                        true,
                    );
                }
            });
        });

        combo_match_mode.on_selection_changed(|_| {
            with_state(|s| {
                if let Some(sel) = s.ui.combo_match_mode.get_string_selection() {
                    accessibility::announce(&format!("Match mode set to: {sel}"), true);
                }
            });
        });

        // ListCtrl events
        list_ctrl.on_item_selected(|_| {
            let suppress = with_state(|s| s.suppress_list_events).unwrap_or(false);
            if !suppress {
                update_summary_and_buttons();
            }
        });
        list_ctrl.on_item_deselected(|_| {
            let suppress = with_state(|s| s.suppress_list_events).unwrap_or(false);
            if !suppress {
                update_summary_and_buttons();
            }
        });
        list_ctrl.on_item_activated(|_| open_current_in_file_manager(false));
        list_ctrl.on_item_right_click(|ev| show_list_context_menu(ev.get_item_index()));
        list_ctrl.on_key_down(|ev| {
            let key = ev.get_key_code().unwrap_or(0);
            if key == WXK_DELETE || key == WXK_NUMPAD_DELETE {
                on_nuke_duplicates();
            } else if key == WXK_RETURN || key == WXK_NUMPAD_ENTER {
                open_current_in_file_manager(false);
            } else if key == WXK_ESCAPE {
                select_all_items(false);
            }
        });

        // Menu events
        frame.on_menu(|ev| {
            let id = ev.get_id();
            match id {
                ID_BROWSE_A => on_browse_folder_a(),
                ID_BROWSE_B => on_browse_folder_b(),
                ID_SWAP_FOLDERS => on_swap_folders(),
                ID_EXIT => {
                    if let Some(f) = with_state(|s| s.ui.frame) {
                        f.close(false);
                    }
                }
                ID_SCAN => on_start_scan(),
                ID_CANCEL_OP => on_cancel(),
                ID_NUKE => on_nuke_duplicates(),
                ID_SELECT_ALL => select_all_items(true),
                ID_DESELECT_ALL => select_all_items(false),
                ID_OPT_SUBFOLDERS => {
                    with_state(|s| {
                        if let Some(mb) = s.ui.frame.get_menu_bar() {
                            let checked = mb.is_item_checked(ID_OPT_SUBFOLDERS);
                            s.ui.chk_subfolders.set_value(checked);
                        }
                    });
                }
                ID_OPT_RECYCLE => {
                    with_state(|s| {
                        if let Some(mb) = s.ui.frame.get_menu_bar() {
                            let checked = mb.is_item_checked(ID_OPT_RECYCLE);
                            s.ui.chk_recycle_bin.set_value(checked);
                        }
                    });
                }
                ID_OPT_CLEAN_EMPTY => {
                    with_state(|s| {
                        if let Some(mb) = s.ui.frame.get_menu_bar() {
                            let checked = mb.is_item_checked(ID_OPT_CLEAN_EMPTY);
                            s.ui.chk_clean_empty.set_value(checked);
                        }
                    });
                }
                ID_OPT_FORCE_UNLOCK => {
                    with_state(|s| {
                        if let Some(mb) = s.ui.frame.get_menu_bar() {
                            let checked = mb.is_item_checked(ID_OPT_FORCE_UNLOCK);
                            s.force_unlock_windows = checked;
                            let msg = if checked {
                                "Windows in-use file lock bypass enabled."
                            } else {
                                "Windows in-use file lock bypass disabled."
                            };
                            accessibility::announce(msg, true);
                        }
                    });
                }
                ID_OPT_SPEECH => {
                    with_state(|s| {
                        if let Some(mb) = s.ui.frame.get_menu_bar() {
                            let enabled = mb.is_item_checked(ID_OPT_SPEECH);
                            accessibility::set_speech_enabled(enabled);
                            if enabled {
                                accessibility::announce(
                                    "Screen reader speech announcements enabled.",
                                    true,
                                );
                            }
                        }
                    });
                }
                ID_SHORTCUTS => show_shortcuts_dialog(),
                ID_GUIDE => show_screen_reader_guide(),
                ID_ABOUT => show_about_dialog(),
                _ => {}
            }
        });

        // Global shortcuts via char_hook (works reliably across platforms & focus targets)
        frame.on_char_hook(|ev| {
            if let WindowEventData::Keyboard(ref k) = ev {
                let code = k.get_key_code().unwrap_or(0);
                let cmd = k.cmd_down();
                let shift = k.shift_down();

                if code == WXK_F5 {
                    on_start_scan();
                    return;
                }
                if code == WXK_F1 {
                    show_shortcuts_dialog();
                    return;
                }
                if code == WXK_ESCAPE {
                    let busy = with_state(|s| s.is_busy).unwrap_or(false);
                    if busy {
                        on_cancel();
                    } else {
                        select_all_items(false);
                    }
                    return;
                }
                if cmd && !shift && code == b'1' as i32 {
                    on_browse_folder_a();
                    return;
                }
                if cmd && !shift && code == b'2' as i32 {
                    on_browse_folder_b();
                    return;
                }
                if cmd && !shift && (code == b'W' as i32 || code == b'w' as i32) {
                    on_swap_folders();
                    return;
                }
                if cmd && shift && (code == b'D' as i32 || code == b'd' as i32) {
                    on_nuke_duplicates();
                    return;
                }
                if cmd && !shift && (code == b'U' as i32 || code == b'u' as i32) {
                    select_all_items(false);
                    return;
                }
                if cmd && !shift && (code == b'A' as i32 || code == b'a' as i32) {
                    // Only override Ctrl+A globally when list_ctrl or non-text widget is focused
                    let in_text = with_state(|s| {
                        s.ui.txt_folder_a.has_focus() || s.ui.txt_folder_b.has_focus()
                    })
                    .unwrap_or(false);
                    if !in_text {
                        select_all_items(true);
                        return;
                    }
                }
            }
            ev.skip(true);
        });

        // Clean up thread-local state on close
        frame.on_close(|ev| {
            if let Some(cancel) = with_state(|s| s.active_cancel.clone()).flatten() {
                cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            STATE.with(|cell| {
                *cell.borrow_mut() = None;
            });
            ev.skip(true);
        });

        app.set_top_window(&frame);
        frame.show(true);
        frame.centre();

        let native_handle = frame.get_handle() as isize;
        accessibility::set_main_window_handle(native_handle);
    });
}

fn show_message(caption: &str, msg: &str, style: MessageDialogStyle) {
    let Some(frame) = with_state(|s| s.ui.frame) else {
        return;
    };
    let dlg = MessageDialog::builder(&frame, msg, caption)
        .with_style(style)
        .build();
    dlg.show_modal();
}

fn ask_yes_no(caption: &str, msg: &str, icon: MessageDialogStyle) -> bool {
    let Some(frame) = with_state(|s| s.ui.frame) else {
        return false;
    };
    let dlg = MessageDialog::builder(&frame, msg, caption)
        .with_style(MessageDialogStyle::YesNo | icon)
        .build();
    dlg.show_modal() == ID_YES
}

fn on_browse_folder_a() {
    let Some((frame, current)) = with_state(|s| (s.ui.frame, s.ui.txt_folder_a.get_value())) else {
        return;
    };
    let dlg = DirDialog::builder(
        &frame,
        "Select Master Folder (Folder A - Master Library)",
        current.trim(),
    )
    .with_style((DirDialogStyle::Default | DirDialogStyle::MustExist).bits())
    .build();
    if dlg.show_modal() == ID_OK {
        if let Some(path) = dlg.get_path() {
            with_state(|s| s.ui.txt_folder_a.set_value(&path));
            accessibility::announce(&format!("Master Folder set to: {path}"), true);
        }
    }
}

fn on_browse_folder_b() {
    let Some((frame, current)) = with_state(|s| (s.ui.frame, s.ui.txt_folder_b.get_value())) else {
        return;
    };
    let dlg = DirDialog::builder(
        &frame,
        "Select Target Folder (Folder B - Compare/Incoming)",
        current.trim(),
    )
    .with_style((DirDialogStyle::Default | DirDialogStyle::MustExist).bits())
    .build();
    if dlg.show_modal() == ID_OK {
        if let Some(path) = dlg.get_path() {
            with_state(|s| s.ui.txt_folder_b.set_value(&path));
            accessibility::announce(&format!("Target Folder set to: {path}"), true);
        }
    }
}

fn on_swap_folders() {
    with_state(|s| {
        let a = s.ui.txt_folder_a.get_value();
        let b = s.ui.txt_folder_b.get_value();
        s.ui.txt_folder_a.set_value(&b);
        s.ui.txt_folder_b.set_value(&a);
        accessibility::announce("Swapped Master Folder and Target Folder.", true);
    });
}

fn get_selected_row_indices(list_ctrl: &ListCtrl) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut item = list_ctrl.get_first_selected_item();
    while item != -1 {
        indices.push(item as usize);
        item = list_ctrl.get_next_item(
            item as i64,
            ListNextItemFlag::All,
            ListItemState::Selected,
        );
    }
    indices
}

fn get_focused_list_index(list_ctrl: &ListCtrl) -> i32 {
    let focused = list_ctrl.get_next_item(-1, ListNextItemFlag::All, ListItemState::Focused);
    if focused != -1 {
        focused
    } else {
        list_ctrl.get_first_selected_item()
    }
}

fn populate_list_items(items: Vec<DuplicateItem>) {
    with_state(|s| {
        s.suppress_list_events = true;
        s.ui.list_ctrl.delete_all_items();
        s.duplicate_items = items;

        for (idx, item) in s.duplicate_items.iter().enumerate() {
            let row = s.ui.list_ctrl.insert_item(idx as i64, &item.file_name, None);
            if row >= 0 {
                s.ui.list_ctrl.set_item_text_by_column(
                    row as i64,
                    1,
                    &item.target_path.to_string_lossy(),
                );
                s.ui.list_ctrl
                    .set_item_text_by_column(row as i64, 2, &item.size_str);
                s.ui.list_ctrl.set_item_text_by_column(
                    row as i64,
                    3,
                    &item.master_path.to_string_lossy(),
                );
                // Select all rows by default so user can immediately delete
                s.ui.list_ctrl.set_item_state(
                    row as i64,
                    ListItemState::Selected,
                    ListItemState::Selected,
                );
            }
        }
        if !s.duplicate_items.is_empty() {
            s.ui.list_ctrl
                .set_item_state(0, ListItemState::Focused, ListItemState::Focused);
        }
        s.suppress_list_events = false;
    });
    update_summary_and_buttons();
}

fn select_all_items(select: bool) {
    let count = with_state(|s| {
        s.suppress_list_events = true;
        let total = s.ui.list_ctrl.get_item_count();
        let state = if select {
            ListItemState::Selected
        } else {
            ListItemState::None
        };
        for idx in 0..total {
            s.ui.list_ctrl
                .set_item_state(idx as i64, state, ListItemState::Selected);
        }
        s.suppress_list_events = false;
        total
    })
    .unwrap_or(0);

    if select {
        accessibility::announce(&format!("Selected all {count} duplicate files."), true);
    } else {
        accessibility::announce("Deselected all files.", true);
    }
    update_summary_and_buttons();
}

fn update_summary_and_buttons() {
    with_state(|s| {
        let selected_indices = get_selected_row_indices(&s.ui.list_ctrl);
        let selected_count = selected_indices.len();
        let total_count = s.duplicate_items.len();

        if total_count > 0 {
            let total_bytes: u64 = selected_indices
                .iter()
                .filter_map(|&idx| s.duplicate_items.get(idx))
                .map(|item| item.file_size)
                .sum();
            let size_str = format_size(total_bytes);
            if selected_count == total_count {
                s.ui.lbl_summary.set_label(&format!(
                    "All {total_count} duplicate files selected ({size_str})."
                ));
            } else if selected_count > 0 {
                s.ui.lbl_summary.set_label(&format!(
                    "{selected_count} of {total_count} duplicate files selected ({size_str})."
                ));
            } else {
                s.ui.lbl_summary.set_label(&format!(
                    "0 of {total_count} duplicate files selected. Press Ctrl+A to select all."
                ));
            }
            let can_nuke = selected_count > 0 && !s.is_busy;
            s.ui.btn_nuke.enable(can_nuke);
            if let Some(mb) = s.ui.frame.get_menu_bar() {
                mb.enable_item(ID_NUKE, can_nuke);
            }
        } else {
            s.ui.lbl_summary.set_label("0 duplicates found.");
            s.ui.btn_nuke.enable(false);
            if let Some(mb) = s.ui.frame.get_menu_bar() {
                mb.enable_item(ID_NUKE, false);
            }
        }
    });
}

fn open_current_in_file_manager(master: bool) {
    let target = with_state(|s| {
        let idx = get_focused_list_index(&s.ui.list_ctrl);
        if idx >= 0 {
            s.duplicate_items.get(idx as usize).map(|item| {
                if master {
                    (item.master_path.clone(), item.file_name.clone())
                } else {
                    (item.target_path.clone(), item.file_name.clone())
                }
            })
        } else {
            None
        }
    })
    .flatten();

    if let Some((path, name)) = target {
        let fm = platform::file_manager_name();
        if path.exists() && platform::reveal_in_file_manager(&path) {
            if master {
                accessibility::announce(&format!("Opened Master File location in {fm}"), true);
            } else {
                accessibility::announce(&format!("Opened {fm} at {name}"), true);
            }
        } else if master {
            accessibility::announce("Master file not found.", true);
        } else {
            accessibility::announce("File no longer exists on disk.", true);
        }
    }
}

fn show_list_context_menu(clicked_idx: i32) {
    let Some(list_ctrl) = with_state(|s| {
        let idx = if clicked_idx >= 0 {
            clicked_idx
        } else {
            get_focused_list_index(&s.ui.list_ctrl)
        };
        if idx >= 0 {
            Some(s.ui.list_ctrl)
        } else {
            None
        }
    })
    .flatten() else {
        return;
    };

    let fm = platform::file_manager_name();
    let mut menu = Menu::builder()
        .append_item(ID_CTX_OPEN_TARGET, &format!("Open in &{fm}\tEnter"), "")
        .append_item(
            ID_CTX_OPEN_MASTER,
            &format!("Open &Master File in {fm}"),
            "",
        )
        .append_separator()
        .append_item(ID_CTX_SELECT_ALL, "Select &All\tCtrl+A", "")
        .append_item(ID_CTX_DESELECT_ALL, "&Deselect All\tEsc", "")
        .append_separator()
        .append_item(ID_CTX_DELETE, "&Delete Selected Files\tDelete", "")
        .build();

    menu.on_selected(|ev| match ev.get_id() {
        ID_CTX_OPEN_TARGET => open_current_in_file_manager(false),
        ID_CTX_OPEN_MASTER => open_current_in_file_manager(true),
        ID_CTX_SELECT_ALL => select_all_items(true),
        ID_CTX_DESELECT_ALL => select_all_items(false),
        ID_CTX_DELETE => on_nuke_duplicates(),
        _ => {}
    });

    list_ctrl.popup_menu(&mut menu, None);
}

fn update_status_ui(pct: u32, message: &str, speak_announcement: bool) {
    with_state(|s| {
        s.ui.progress_bar.set_value(pct.min(100) as i32);
        s.ui.lbl_status.set_label(message);
    });
    if speak_announcement {
        accessibility::announce(message, true);
    }
}

fn post_status_from_worker(pct: u32, message: String) {
    wxdragon::call_after(Box::new(move || {
        update_status_ui(pct, &message, false);
    }));
    wxdragon::wake_up_idle();
}

fn on_start_scan() {
    let snapshot = with_state(|s| {
        if s.is_busy {
            return None;
        }
        Some((
            s.ui.txt_folder_a.get_value().trim().to_string(),
            s.ui.txt_folder_b.get_value().trim().to_string(),
            s.ui.radio_delete_target.get_selection(),
            s.ui.chk_subfolders.is_checked(),
            s.ui.combo_match_mode.get_selection().unwrap_or(0),
            s.ui.combo_match_mode
                .get_string_selection()
                .unwrap_or_else(|| "Content only".to_string()),
        ))
    })
    .flatten();

    let Some((folder_a_str, folder_b_str, del_sel, include_subfolders, mode_idx, mode_desc)) =
        snapshot
    else {
        return;
    };

    let folder_a = PathBuf::from(&folder_a_str);
    let folder_b = PathBuf::from(&folder_b_str);

    if folder_a_str.is_empty() || !folder_a.is_dir() {
        show_message(
            "Invalid Master Folder",
            "Please select a valid Master Folder (Folder A).",
            MessageDialogStyle::OK | MessageDialogStyle::IconWarning,
        );
        with_state(|s| s.ui.txt_folder_a.set_focus());
        accessibility::announce("Error: Please select a valid Master Folder A.", true);
        return;
    }

    if folder_b_str.is_empty() || !folder_b.is_dir() {
        show_message(
            "Invalid Target Folder",
            "Please select a valid Target Folder (Folder B).",
            MessageDialogStyle::OK | MessageDialogStyle::IconWarning,
        );
        with_state(|s| s.ui.txt_folder_b.set_focus());
        accessibility::announce("Error: Please select a valid Target Folder B.", true);
        return;
    }

    let canon_a = std::fs::canonicalize(&folder_a).unwrap_or_else(|_| folder_a.clone());
    let canon_b = std::fs::canonicalize(&folder_b).unwrap_or_else(|_| folder_b.clone());
    if canon_a == canon_b {
        show_message(
            "Identical Folders",
            "Master Folder and Target Folder cannot be the same directory.",
            MessageDialogStyle::OK | MessageDialogStyle::IconWarning,
        );
        accessibility::announce(
            "Error: Master Folder and Target Folder cannot be the exact same directory.",
            true,
        );
        return;
    }

    let delete_from = if del_sel == 0 {
        DeleteFrom::B
    } else {
        DeleteFrom::A
    };
    let match_mode = match mode_idx {
        1 => MatchMode::NameNoExt,
        2 => MatchMode::ExactName,
        3 => MatchMode::ContentAndName,
        _ => MatchMode::Content,
    };

    let scanner = DuplicateScanner::new(
        &folder_a,
        &folder_b,
        delete_from,
        include_subfolders,
        match_mode,
    );
    let cancel_handle = scanner.cancel_handle();

    with_state(|s| {
        s.is_busy = true;
        s.active_cancel = Some(cancel_handle);
        s.duplicate_items.clear();
        s.last_total_target_files = 0;
        s.ui.btn_scan.enable(false);
        s.ui.btn_cancel.enable(true);
        s.ui.btn_nuke.enable(false);
        if let Some(mb) = s.ui.frame.get_menu_bar() {
            mb.enable_item(ID_SCAN, false);
            mb.enable_item(ID_CANCEL_OP, true);
            mb.enable_item(ID_NUKE, false);
        }
        s.ui.list_ctrl.delete_all_items();
        s.ui.lbl_summary.set_label("Scanning...");
        s.ui.progress_bar.set_value(0);
    });

    let target_name = if delete_from == DeleteFrom::B {
        "Folder B"
    } else {
        "Folder A"
    };
    accessibility::announce(
        &format!("Starting scan with {mode_desc}. Comparing folders to remove duplicates from {target_name}..."),
        true,
    );
    log::info!(
        "Starting scan. Master: '{}', Target: '{}', DeleteFrom: '{:?}', Mode: '{:?}'",
        folder_a.display(),
        folder_b.display(),
        delete_from,
        match_mode
    );

    thread::spawn(move || {
        let cb = |pct: u32, _max: u32, msg: &str| {
            post_status_from_worker(pct, msg.to_string());
        };
        let result = scanner.run(Some(&cb));
        wxdragon::call_after(Box::new(move || {
            on_scan_completed(result);
        }));
        wxdragon::wake_up_idle();
    });
}

fn on_scan_completed(result: ScanResult) {
    with_state(|s| {
        s.is_busy = false;
        s.active_cancel = None;
        s.ui.btn_scan.enable(true);
        s.ui.btn_cancel.enable(false);
        if let Some(mb) = s.ui.frame.get_menu_bar() {
            mb.enable_item(ID_SCAN, true);
            mb.enable_item(ID_CANCEL_OP, false);
        }
        s.last_total_target_files = result.total_target_files;
    });

    if result.cancelled {
        update_status_ui(0, "Scan was cancelled by user.", true);
        with_state(|s| s.ui.lbl_summary.set_label("Scan cancelled."));
        return;
    }

    let total_count = result.duplicates.len();
    let total_size_str = format_size(result.total_duplicate_bytes);
    populate_list_items(result.duplicates);

    let summary_str = format!("Found {total_count} duplicate files ({total_size_str}).");
    update_status_ui(100, &summary_str, false);
    log::info!(
        "Scan completed: {} duplicate files found ({}).",
        total_count,
        total_size_str
    );

    if total_count > 0 {
        with_state(|s| s.ui.list_ctrl.set_focus());
        accessibility::announce(
            &format!(
                "Scan complete. Found {total_count} duplicate files totaling {total_size_str}. All files selected. Press Delete to delete, or use arrow keys to browse."
            ),
            true,
        );
    } else {
        accessibility::announce(
            "Scan complete. No duplicate files found between the two folders.",
            true,
        );
    }
}

fn on_cancel() {
    let had_active = with_state(|s| {
        if let Some(ref cancel) = s.active_cancel {
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
            s.ui.btn_cancel.enable(false);
            if let Some(mb) = s.ui.frame.get_menu_bar() {
                mb.enable_item(ID_CANCEL_OP, false);
            }
            true
        } else {
            false
        }
    })
    .unwrap_or(false);

    if had_active {
        accessibility::announce("Cancelling current operation...", true);
    }
}

fn on_nuke_duplicates() {
    let busy = with_state(|s| s.is_busy).unwrap_or(false);
    if busy {
        return;
    }

    let (mut items_to_delete, total_found) = with_state(|s| {
        let indices = get_selected_row_indices(&s.ui.list_ctrl);
        let selected: Vec<DuplicateItem> = indices
            .into_iter()
            .filter_map(|i| s.duplicate_items.get(i).cloned())
            .collect();
        (selected, s.duplicate_items.len())
    })
    .unwrap_or((Vec::new(), 0));

    if items_to_delete.is_empty() {
        if total_found > 0 {
            let yes = ask_yes_no(
                "Delete All Duplicates?",
                &format!(
                    "No specific files are currently selected.\n\nDo you want to select and delete all {total_found} duplicate files?"
                ),
                MessageDialogStyle::IconQuestion,
            );
            if yes {
                select_all_items(true);
                items_to_delete = with_state(|s| {
                    let indices = get_selected_row_indices(&s.ui.list_ctrl);
                    indices
                        .into_iter()
                        .filter_map(|i| s.duplicate_items.get(i).cloned())
                        .collect()
                })
                .unwrap_or_default();
            } else {
                accessibility::announce("Deletion cancelled.", true);
                return;
            }
        }

        if items_to_delete.is_empty() {
            show_message(
                "No Files Selected",
                "No duplicates selected for deletion.\nPlease select files in the list or press Ctrl+A to select all.",
                MessageDialogStyle::OK | MessageDialogStyle::IconInformation,
            );
            accessibility::announce("No files selected for deletion.", true);
            return;
        }
    }

    let count = items_to_delete.len();
    let total_bytes: u64 = items_to_delete.iter().map(|i| i.file_size).sum();
    let size_str = format_size(total_bytes);

    let Some((use_recycle, clean_empty, force_unlock, target_dir, include_subfolders, cached_total_files)) =
        with_state(|s| {
            let use_recycle = s.ui.chk_recycle_bin.is_checked();
            let clean_empty = s.ui.chk_clean_empty.is_checked();
            let force_unlock = s.force_unlock_windows;
            let del_from_b = s.ui.radio_delete_target.get_selection() == 0;
            let target_dir = if del_from_b {
                PathBuf::from(s.ui.txt_folder_b.get_value().trim())
            } else {
                PathBuf::from(s.ui.txt_folder_a.get_value().trim())
            };
            (
                use_recycle,
                clean_empty,
                force_unlock,
                target_dir,
                s.ui.chk_subfolders.is_checked(),
                s.last_total_target_files,
            )
        })
    else {
        return;
    };

    let dest_str = if use_recycle {
        "Recycle Bin / Trash (Restorable)"
    } else {
        "PERMANENT DELETION (Cannot be undone)"
    };

    let confirm_msg = if count == total_found {
        format!(
            "Are you sure you want to delete all {count} duplicate file(s) ({size_str})?\n\nDestination: {dest_str}\n\nPress Enter or click Yes to proceed with deletion."
        )
    } else {
        format!(
            "You have {count} of {total_found} duplicate file(s) selected ({size_str}).\n\nDestination: {dest_str}\n\nPress Enter or click Yes to delete the {count} selected files."
        )
    };

    if !ask_yes_no(
        "Confirm Duplicate Deletion",
        &confirm_msg,
        MessageDialogStyle::IconWarning,
    ) {
        log::info!("Deletion cancelled by user in confirmation dialog.");
        accessibility::announce("Deletion cancelled.", true);
        return;
    }

    let total_folder_files = if cached_total_files > 0 {
        cached_total_files
    } else {
        let count_on_disk = collect_files(&target_dir, include_subfolders, None).len();
        if count_on_disk > 0 {
            count_on_disk
        } else {
            count
        }
    };

    let deleter = DuplicateDeleter::new(
        items_to_delete,
        DeleteOptions {
            use_recycle_bin: use_recycle,
            force_unlock_in_use: force_unlock,
        },
        clean_empty,
        Some(target_dir),
        total_folder_files,
    );
    let cancel_handle = deleter.cancel_handle();

    with_state(|s| {
        s.is_busy = true;
        s.active_cancel = Some(cancel_handle);
        s.ui.btn_scan.enable(false);
        s.ui.btn_cancel.enable(true);
        s.ui.btn_nuke.enable(false);
        if let Some(mb) = s.ui.frame.get_menu_bar() {
            mb.enable_item(ID_SCAN, false);
            mb.enable_item(ID_CANCEL_OP, true);
            mb.enable_item(ID_NUKE, false);
        }
    });

    accessibility::announce(&format!("Deleting {count} duplicate files..."), true);
    log::info!(
        "Starting deletion of {} files ({}) with RecycleBin={}, ForceUnlock={}",
        count,
        size_str,
        use_recycle,
        force_unlock
    );

    thread::spawn(move || {
        let cb = |pct: u32, _max: u32, msg: &str| {
            post_status_from_worker(pct, msg.to_string());
        };
        let report = deleter.run(Some(&cb));
        wxdragon::call_after(Box::new(move || {
            on_delete_completed(report);
        }));
        wxdragon::wake_up_idle();
    });
}

fn on_delete_completed(report: DeleteReport) {
    with_state(|s| {
        s.is_busy = false;
        s.active_cancel = None;
        s.ui.btn_scan.enable(true);
        s.ui.btn_cancel.enable(false);
        if let Some(mb) = s.ui.frame.get_menu_bar() {
            mb.enable_item(ID_SCAN, true);
            mb.enable_item(ID_CANCEL_OP, false);
        }
    });

    let freed_str = format_size(report.freed_bytes);
    let (pct_str, pct_words) = format_percent(report.percent_deleted);

    log::info!(
        "Deletion run finished: deleted={}, failed={}, reboot_scheduled={}, freed={}, pct={}",
        report.deleted_count,
        report.failed_count,
        report.scheduled_reboot_count,
        freed_str,
        pct_str
    );

    if report.cancelled {
        let msg = format!(
            "Deletion stopped: Deleted {} files ({pct_str} of folder, {freed_str}).",
            report.deleted_count
        );
        update_status_ui(0, &msg, true);
        with_state(|s| s.ui.lbl_summary.set_label(&msg));
        return;
    }

    // Refresh list by keeping only files that still exist on disk
    let remaining = with_state(|s| {
        s.duplicate_items
            .iter()
            .filter(|item| item.target_path.exists())
            .cloned()
            .collect::<Vec<_>>()
    })
    .unwrap_or_default();
    populate_list_items(remaining);

    let mut summary_msg = format!(
        "Deletion finished: {} files deleted ({pct_str} of folder contents, {freed_str} freed).",
        report.deleted_count
    );
    if report.failed_count > 0 {
        summary_msg.push_str(&format!(" {} files could not be deleted.", report.failed_count));
    }
    update_status_ui(100, &summary_msg, false);

    let mut speech_text = format!(
        "Deletion complete. {} files deleted. That is {pct_words} of the folder contents. Reclaimed {freed_str} of disk space.",
        report.deleted_count
    );
    if report.failed_count > 0 {
        speech_text.push_str(&format!(
            " Warning: {} files failed to delete.",
            report.failed_count
        ));
    }
    accessibility::announce(&speech_text, true);

    if report.failed_count > 0 {
        let mut lines: Vec<String> = report
            .errors
            .iter()
            .take(10)
            .map(|e| format!("{}: {}", e.path.display(), e.message))
            .collect();
        if report.errors.len() > 10 {
            lines.push(format!("...and {} more.", report.errors.len() - 10));
        }
        let err_details = lines.join("\n");

        let mut dialog_msg = format!(
            "{} file(s) deleted. That is {pct_str} of the folder contents.\n\nFailed to delete {} file(s):\n{err_details}",
            report.deleted_count, report.failed_count
        );
        if report.scheduled_reboot_count > 0 {
            dialog_msg.push_str(&format!(
                "\n\n{} file(s) locked by other programs have been scheduled for automatic deletion on the next Windows restart.",
                report.scheduled_reboot_count
            ));
        }
        dialog_msg.push_str("\n\nCheck duplicate_nuker.log for full details.");

        show_message(
            "Deletion Report",
            &dialog_msg,
            MessageDialogStyle::OK | MessageDialogStyle::IconWarning,
        );

        #[cfg(target_os = "macos")]
        if report.needs_macos_permission_help
            || report
                .errors
                .iter()
                .any(|e| e.error_kind == DeleteErrorKind::PermissionDenied)
        {
            let help_prompt = format!(
                "{}\n\nWould you like to open macOS Full Disk Access settings now?",
                duplicate_nuker_core::deleter_macos::MACOS_PERMISSION_HELP_GUI
            );
            accessibility::announce(
                "macOS permission required to delete files. Opening permission instructions.",
                true,
            );
            if ask_yes_no(
                "macOS Permissions Required",
                &help_prompt,
                MessageDialogStyle::IconWarning,
            ) {
                platform::open_macos_full_disk_access_settings();
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = DeleteErrorKind::PermissionDenied;
    } else {
        show_message(
            "Duplicate Cleanup Complete",
            &format!(
                "{} file(s) deleted.\nThat is {pct_str} of the folder contents.\n\nReclaimed {freed_str} of disk space.",
                report.deleted_count
            ),
            MessageDialogStyle::OK | MessageDialogStyle::IconInformation,
        );
    }
}

fn show_shortcuts_dialog() {
    let fm = platform::file_manager_name();
    let shortcuts_text = format!(
        "Duplicate Nuker Keyboard Shortcuts:\n\n\
        Navigation & Folders:\n\
        • Alt+M or Ctrl+1: Browse Master Folder (Folder A)\n\
        • Alt+T or Ctrl+2: Browse Target Folder (Folder B)\n\
        • Ctrl+W: Swap Master and Target Folders\n\
        • Tab / Shift+Tab: Move through controls\n\n\
        Scan & Deletion:\n\
        • F5: Start Duplicate Scan\n\
        • Escape: Cancel ongoing Scan or Deletion\n\
        • Delete key, Alt+D, or Ctrl+Shift+D: Delete Selected Duplicates\n\n\
        Duplicate Files List:\n\
        • Up/Down Arrow: Navigate files\n\
        • Shift + Up/Down: Select range of files\n\
        • Ctrl + Click / Space: Add/remove file from selection\n\
        • Ctrl+A: Select all duplicate files\n\
        • Escape / Ctrl+U: Deselect all files\n\
        • Enter or Double-Click: Open file location in {fm}\n\
        • Right-Click or Apps Key: Context menu ({fm}, Delete, Select All)\n\n\
        Help:\n\
        • F1: Keyboard Shortcuts Guide"
    );
    show_message(
        "Keyboard Shortcuts",
        &shortcuts_text,
        MessageDialogStyle::OK | MessageDialogStyle::IconInformation,
    );
    accessibility::announce("Opened Keyboard Shortcuts Guide.", true);
}

fn show_screen_reader_guide() {
    let guide_text = "Screen Reader Accessibility Guide:\n\n\
        Duplicate Nuker is engineered specifically for full screen reader compatibility with NVDA, JAWS, Windows Narrator, macOS VoiceOver, and Linux Orca.\n\n\
        Key features for screen reader users:\n\
        1. Automatic announcements: Every step (scanning status, duplicate totals, selection changes, deletion summary) is spoken and sent to Braille displays.\n\
        2. File Explorer List: Standard native list view. Navigate with Arrow keys, multi-select with Shift+Arrows or Ctrl+A, and press Delete to remove selected files.\n\
        3. Safe by default: Duplicates are moved to the Recycle Bin / Trash by default, making every deletion restorable.\n\
        4. Quick Navigation: All fields and actions have direct Alt-key mnemonics and Ctrl/Cmd shortcuts.";
    show_message(
        "Screen Reader Guide",
        guide_text,
        MessageDialogStyle::OK | MessageDialogStyle::IconInformation,
    );
    accessibility::announce("Opened Screen Reader Accessibility Guide.", true);
}

fn show_about_dialog() {
    let about_text = "Duplicate Nuker v2.0\n\
        A fast, native, cross-platform file duplicate comparison and removal tool (Windows, macOS, Linux).\n\n\
        Designed with screen reader accessibility, native speed, and ease of use at its core.";
    show_message(
        "About Duplicate Nuker",
        about_text,
        MessageDialogStyle::OK | MessageDialogStyle::IconInformation,
    );
}
