#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod agents;
mod autostart;
mod bar;
mod commands;
mod features;
mod drop_data;
mod finder;
mod model;
mod navigation;
mod surfaces;
mod browser_protocol;
mod browser_fill;
mod screen_helper;
mod warm_ai;
mod screen_controls;
mod chat_bubble;
mod chat_agent;
mod diag;
mod fullscreen;
mod focus;
mod claude_chat;
mod screen_region;
mod menu_theme;
mod pet;
mod file_halo;
mod held_refs;
mod held_preview;
mod pet_art;
use model::*;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Emitter, Manager,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};
use tauri_plugin_notification::NotificationExt;

struct Core {
    db: Mutex<Connection>,
    revision: Mutex<u64>,
    wake: Condvar,
    run: String,
    data_path: PathBuf,
    warning: Mutex<Option<String>>,
    workers: Mutex<Vec<Arc<Mutex<std::process::Child>>>>,
    agents: Mutex<std::collections::HashMap<String, Arc<agents::Session>>>,
    /// The most recently removed item and when it was removed, for a short undo window.
    undo: Mutex<Option<(Item, i64)>>,
}
const UNDO_MS: i64 = 10_000;
type Shared = Arc<Core>;
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    items: Vec<Item>,
    theme: String,
    data_path: String,
    warning: Option<String>,
    native: bool,
    agent_attention: usize,
    pet_appearance: String,
    quiet_mode: bool,
    focus_id: String,
    hotkey: String,
}

fn rows(db: &Connection) -> Result<Vec<Item>, String> {
    let mut st = db
        .prepare("SELECT payload FROM items ORDER BY created DESC")
        .map_err(err)?;
    let r = st.query_map([], |r| r.get::<_, String>(0)).map_err(err)?;
    r.map(|s| serde_json::from_str(&s.map_err(err)?).map_err(err))
        .collect()
}
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn put(db: &Connection, item: &Item) -> Result<(), String> {
    let payload = serde_json::to_string(item).map_err(err)?;
    let (count,bytes):(i64,i64)=db.query_row("SELECT COUNT(*),COALESCE(SUM(length(CAST(payload AS BLOB))),0) FROM items WHERE id!=?1",[&item.id],|r|Ok((r.get(0)?,r.get(1)?))).map_err(err)?;
    if count >= 2000 || bytes + payload.len() as i64 > 3 * 1024 * 1024 {
        return Err(
            "Local storage capacity reached. Export a backup and clear old entries.".into(),
        );
    }
    db.execute("INSERT INTO items(id,kind,created,payload) VALUES(?1,?2,?3,?4) ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,payload=excluded.payload",params![item.id,item.kind,item.created_at,payload]).map_err(err)?;
    Ok(())
}
/// Recently used files stay on the shelf this long after their last use.
const RECENT_FOR_MS: i64 = 3_600_000;
const RECENT_LIMIT: usize = 20;
/// Records each path as used now: one `recent` row per path, refreshed on reuse. Pinned paths are skipped.
fn upsert_recent(db: &Connection, paths: &[String], now_ms: i64) -> Result<(), String> {
    let all = rows(db)?;
    let mut seen = std::collections::HashSet::new();
    for path in paths.iter().filter(|path| seen.insert(path.as_str())) {
        if all.iter().any(|i| i.kind == "shelf" && i.path == *path) {
            continue;
        }
        let mut item = all
            .iter()
            .find(|i| i.kind == "recent" && i.path == *path)
            .cloned()
            .unwrap_or_else(|| Item {
                id: new_id(),
                kind: "recent".into(),
                title: clip_title(
                    &Path::new(path)
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| path.clone()),
                ),
                path: path.clone(),
                ..Default::default()
            });
        item.created_at = now_ms;
        put(db, &item)?;
    }
    prune_recent(db, now_ms)
}
/// Drops recent files unused for an hour, then all but the newest 20. Runs on read and write; no timer.
fn prune_recent(db: &Connection, now_ms: i64) -> Result<(), String> {
    let mut recent: Vec<Item> = rows(db)?.into_iter().filter(|i| i.kind == "recent").collect();
    recent.sort_by_key(|i| std::cmp::Reverse(i.created_at));
    for (index, item) in recent.iter().enumerate() {
        if index >= RECENT_LIMIT || item.created_at < now_ms - RECENT_FOR_MS {
            db.execute("DELETE FROM items WHERE id=?1", [&item.id]).map_err(err)?;
        }
    }
    Ok(())
}
/// Removes recent rows for paths that are now pinned on the shelf.
fn drop_recent(db: &Connection, paths: &[String]) -> Result<(), String> {
    for item in rows(db)?.into_iter().filter(|i| i.kind == "recent" && paths.contains(&i.path)) {
        db.execute("DELETE FROM items WHERE id=?1", [&item.id]).map_err(err)?;
    }
    Ok(())
}
/// Keeps a recent file on the shelf for good.
fn pin(db: &Connection, id: &str) -> Result<(), String> {
    let mut item = get(db, id)?;
    if item.kind != "recent" {
        return Err("Only recent files can be pinned.".into());
    }
    if rows(db)?.iter().any(|i| i.kind == "shelf" && i.path == item.path) {
        return drop_recent(db, &[item.path]);
    }
    if !Path::new(&item.path).exists() {
        return Err("A dropped path no longer exists.".into());
    }
    if rows(db)?.iter().filter(|i| i.kind == "shelf").count() >= 50 {
        return Err("Shelf limit is 50 entries.".into());
    }
    item.kind = "shelf".into();
    put(db, &item)
}
/// Notes files the user just used, off the calling thread so UI threads never wait on the database.
pub(crate) fn note_recent(app: &tauri::AppHandle, paths: Vec<String>) {
    let app = app.clone();
    std::thread::spawn(move || {
        let Some(core) = app.try_state::<Shared>() else {
            return;
        };
        let saved = core
            .db
            .lock()
            .ok()
            .is_some_and(|db| upsert_recent(&db, &paths, now()).is_ok());
        if saved {
            changed(&app, &core);
        }
    });
}
#[tauri::command]
fn pin_recent(app: tauri::AppHandle, core: tauri::State<Shared>, id: String) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    pin(&db, &id)?;
    drop(db);
    changed(&app, &core);
    Ok(())
}
fn get(db: &Connection, id: &str) -> Result<Item, String> {
    let raw: String = db
        .query_row("SELECT payload FROM items WHERE id=?1", [id], |r| r.get(0))
        .map_err(err)?;
    serde_json::from_str(&raw).map_err(err)
}
fn changed(app: &tauri::AppHandle, c: &Core) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let core = handle.state::<Shared>();
        let Ok(db) = core.db.lock() else { return };
        if let Ok(items) = rows(&db) {
            focus::refresh(&db, &items);
        }
    });
    if let Ok(mut r) = c.revision.lock() {
        *r += 1;
        c.wake.notify_all();
    }
    let _ = app.emit("data-changed", ());
    pet::refresh_indicators(app);
}
#[tauri::command]
fn snapshot(core: tauri::State<Shared>) -> Result<Snapshot, String> {
    let db = core.db.lock().map_err(err)?;
    prune_recent(&db, now())?;
    let mut items = rows(&db)?;
    for i in &mut items {
        if i.kind == "timer" && i.state == "running" {
            i.remaining_ms = remaining(i, now(), ticks(), &core.run);
        }
    }
    let theme = db
        .query_row("SELECT value FROM settings WHERE key='theme'", [], |r| {
            r.get(0)
        })
        .unwrap_or_else(|_| "dark".to_string());
    Ok(Snapshot {
        theme,
        data_path: core.data_path.display().to_string(),
        warning: core.warning.lock().map_err(err)?.clone(),
        native: true,
        quiet_mode: db.query_row("SELECT value FROM settings WHERE key='quiet_mode'",[],|row|row.get::<_,String>(0)).is_ok_and(|value|value=="true"),
        agent_attention: agents::attention_count(&db)?,
        pet_appearance: db.query_row("SELECT value FROM settings WHERE key='pet_appearance'", [], |row| row.get(0)).unwrap_or_else(|_| "calico".into()),
        hotkey: saved_hotkey(&db),
        focus_id: {
            let setting: Option<String> = db.query_row("SELECT value FROM settings WHERE key='focus'", [], |row| row.get(0)).ok();
            focus_for_today(setting.as_deref(), &today(), &items).map(|item| item.id).unwrap_or_default()
        },
        items,
    })
}
/// Today's date on the local clock, as YYYY-MM-DD. Focus pins expire when it changes.
pub(crate) fn today() -> String {
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}
/// The open todo pinned as focus, if the pin was made today. The setting is "{todo_id}|{date}".
fn focus_for_today(setting: Option<&str>, today: &str, items: &[Item]) -> Option<Item> {
    let (id, day) = setting?.split_once('|')?;
    if day != today {
        return None;
    }
    items.iter().find(|i| i.kind == "todo" && !i.done && i.id == id).cloned()
}
/// Saves the greeting's answer as a todo and pins it as today's focus. Returns the todo id.
pub(crate) fn add_focus(app: &tauri::AppHandle, title: &str) -> Result<String, String> {
    let core = app.state::<Shared>();
    let db = core.db.lock().map_err(err)?;
    let item = Item { id: new_id(), kind: "todo".into(), title: clip_title(title), created_at: now(), ..Default::default() };
    validate(&item)?;
    put(&db, &item)?;
    pin_focus(&db, &item.id)?;
    drop(db);
    changed(app, &core);
    Ok(item.id)
}
pub(crate) fn focus_pinned_today(app: &tauri::AppHandle) -> bool {
    let Some(core) = app.try_state::<Shared>() else { return false };
    let Ok(db) = core.db.lock() else { return false };
    let setting: Option<String> = db.query_row("SELECT value FROM settings WHERE key='focus'", [], |row| row.get(0)).ok();
    rows(&db).is_ok_and(|items| focus_for_today(setting.as_deref(), &today(), &items).is_some())
}
pub(crate) fn pin_focus(db: &Connection, id: &str) -> Result<(), String> {
    let value = if id.is_empty() { String::new() } else { format!("{id}|{}", today()) };
    db.execute("INSERT INTO settings(key,value) VALUES('focus',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [value])
        .map_err(err)?;
    Ok(())
}
/// The bar's hotkey is one of a few presets, so a typo can never leave Buddy unreachable.
const HOTKEYS: [&str; 3] = ["Ctrl+Alt+Space", "Ctrl+Shift+Space", "Alt+Shift+K"];
fn valid_hotkey(keys: &str) -> bool {
    HOTKEYS.contains(&keys)
}
fn saved_hotkey(db: &Connection) -> String {
    db.query_row("SELECT value FROM settings WHERE key='hotkey'", [], |row| row.get::<_, String>(0))
        .ok()
        .filter(|keys| valid_hotkey(keys))
        .unwrap_or_else(|| HOTKEYS[0].into())
}
#[tauri::command]
fn set_hotkey(app: tauri::AppHandle, core: tauri::State<Shared>, keys: String) -> Result<(), String> {
    if !valid_hotkey(&keys) {
        return Err("Pick one of the listed shortcuts.".into());
    }
    let old = saved_hotkey(&*core.db.lock().map_err(err)?);
    if old == keys {
        return Ok(());
    }
    let _ = app.global_shortcut().unregister(old.as_str());
    if app.global_shortcut().register(keys.as_str()).is_err() {
        let _ = app.global_shortcut().register(old.as_str());
        return Err(format!("{keys} is already used by another app."));
    }
    core.db
        .lock()
        .map_err(err)?
        .execute("INSERT INTO settings(key,value) VALUES('hotkey',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [&keys])
        .map_err(err)?;
    changed(&app, &core);
    Ok(())
}
pub(crate) fn log_error(app: &tauri::AppHandle, message: &str) {
    if let Some(core) = app.try_state::<Shared>() {
        diag::log(&core.data_path.join("buddy.log"), message);
    }
}
fn process_ram_mb() -> u64 {
    use windows_sys::Win32::System::{ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS}, Threading::GetCurrentProcess};
    let mut counters = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..unsafe { std::mem::zeroed() } };
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) } != 0;
    if ok { counters.WorkingSetSize as u64 / (1024 * 1024) } else { 0 }
}
/// Version, platform, memory, a few on/off settings and the last log lines. No todo text or paths.
#[tauri::command]
fn diagnostics(app: tauri::AppHandle, core: tauri::State<Shared>) -> String {
    let flags = [
        ("quiet", pet::quiet(&app)),
        ("start_with_windows", autostart::enabled()),
        ("agent_connected", chat_agent::chosen(&app).is_some()),
    ];
    diag::report(
        env!("CARGO_PKG_VERSION"),
        &format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        process_ram_mb(),
        &flags,
        &diag::tail(&core.data_path.join("buddy.log"), 50),
    )
}
#[tauri::command]
fn set_pet(app: tauri::AppHandle, key: String) -> Result<(), String> {
    let pet = pet::APPEARANCES.into_iter().find(|pet| pet.key() == key).ok_or("That pet is not available.")?;
    pet::set_appearance(&app, pet);
    Ok(())
}
#[tauri::command]
fn todo_open(app: tauri::AppHandle) {
    navigation::todo(app, pet::appearance().palette());
}
#[tauri::command]
fn set_focus(app: tauri::AppHandle, core: tauri::State<Shared>, id: String) -> Result<(), String> {
    pin_focus(&*core.db.lock().map_err(err)?, &id)?;
    changed(&app, &core);
    Ok(())
}
/// Starts a 25-minute timer linked to the todo, titled like it.
#[tauri::command]
fn start_focus(app: tauri::AppHandle, id: String) -> Result<(), String> {
    focus_timer(&app, id)
}
pub(crate) fn focus_timer(app: &tauri::AppHandle, id: String) -> Result<(), String> {
    let core = app.state::<Shared>();
    let db = core.db.lock().map_err(err)?;
    let todo = get(&db, &id)?;
    if todo.kind != "todo" {
        return Err("Only a todo can start a focus timer.".into());
    }
    start_timer_in(&db, todo.title, 25, todo.project_id, Some(id), &core.run, true)?;
    drop(db);
    changed(app, &core);
    pet::cue(app, pet_art::Cue::FocusStart);
    Ok(())
}
#[tauri::command]
fn save_item(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    mut item: Item,
) -> Result<(), String> {
    validate(&item)?;
    if item.kind == "timer" || item.kind == "attention" || item.kind == "receipt" {
        return Err("Use the dedicated action for this item.".into());
    }
    let db = core.db.lock().map_err(err)?;
    let mut saved_cue = None;
    if let Ok(old) = get(&db, &item.id) {
        if old.kind != item.kind {
            return Err("An item's type cannot change.".into());
        }
        item.created_at = old.created_at;
    } else {
        let all = rows(&db)?;
        if all.len() >= 1900 {
            return Err("Local item limit reached. Export and clear old entries first.".into());
        }
        if item.kind == "shelf" && all.iter().filter(|i| i.kind == "shelf").count() >= 50 {
            return Err("Shelf limit is 50 entries.".into());
        }
        saved_cue = match item.kind.as_str() {
            "todo" => Some(pet_art::Cue::TodoSaved),
            "reminder" => Some(pet_art::Cue::ReminderSaved),
            _ => None,
        };
        item.id = new_id();
        item.created_at = now();
    }
    if item.kind == "reminder" && !item.done && item.due_at <= now() {
        return Err("Choose a reminder time in the future.".into());
    }
    put(&db, &item)?;
    drop(db);
    changed(&app, &core);
    if let Some(cue) = saved_cue {
        pet::cue(&app, cue);
    }
    Ok(())
}
#[tauri::command]
fn remove_item(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    id: String,
) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    let i = get(&db, &id)?;
    if i.kind == "timer" && i.state == "running" {
        return Err("Pause the timer before removing it.".into());
    }
    db.execute("DELETE FROM items WHERE id=?1", [id])
        .map_err(err)?;
    drop(db);
    *core.undo.lock().map_err(err)? = Some((i, now()));
    changed(&app, &core);
    Ok(())
}
#[tauri::command]
fn undo_remove(app: tauri::AppHandle, core: tauri::State<Shared>) -> Result<(), String> {
    let last = core.undo.lock().map_err(err)?.take();
    let db = core.db.lock().map_err(err)?;
    restore_removed(&db, last, now())?;
    drop(db);
    changed(&app, &core);
    Ok(())
}
fn restore_removed(db: &Connection, last: Option<(Item, i64)>, at: i64) -> Result<(), String> {
    let Some((item, _)) = last.filter(|(_, removed_at)| at - removed_at <= UNDO_MS) else {
        return Err("Nothing to undo.".into());
    };
    if get(db, &item.id).is_ok() {
        return Ok(());
    }
    validate(&item)?;
    put(db, &item)
}
#[tauri::command]
fn snooze_item(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    id: String,
    minutes: u32,
) -> Result<(), String> {
    let mut db = core.db.lock().map_err(err)?;
    snooze_alert(&mut db, &id, minutes, now())?;
    drop(db);
    changed(&app, &core);
    pet::cue(&app, pet_art::Cue::ReminderSaved);
    Ok(())
}
/// Reopens the reminder behind a due alert (or creates one for a finished timer) and drops the alert.
fn snooze_alert(db: &mut Connection, alert_id: &str, minutes: u32, at: i64) -> Result<(), String> {
    if !(1..=1440).contains(&minutes) {
        return Err("Snooze between 1 minute and 24 hours.".into());
    }
    let alert = get(db, alert_id)?;
    let Some(original_id) = alert_id
        .strip_prefix("due-")
        .filter(|_| alert.kind == "attention")
    else {
        return Err("Only due reminders and timers can be snoozed.".into());
    };
    let due_at = at + i64::from(minutes) * 60_000;
    let tx = db.transaction().map_err(err)?;
    let reminder = match get(&tx, original_id) {
        Ok(mut original) if original.kind == "reminder" => {
            original.done = false;
            original.due_at = due_at;
            original
        }
        _ => Item {
            id: new_id(),
            kind: "reminder".into(),
            title: alert.title.clone(),
            created_at: at,
            due_at,
            ..Default::default()
        },
    };
    put(&tx, &reminder)?;
    tx.execute("DELETE FROM items WHERE id=?1", [alert_id])
        .map_err(err)?;
    tx.commit().map_err(err)
}
#[tauri::command]
fn toggle_item(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    id: String,
) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    let mut i = get(&db, &id)?;
    if !["todo", "attention"].contains(&i.kind.as_str()) {
        return Err("This item cannot be checked off.".into());
    }
    i.done = !i.done;
    put(&db, &i)?;
    drop(db);
    changed(&app, &core);
    if i.kind == "todo" && i.done {
        pet::cue(&app, pet_art::Cue::TodoDone);
    }
    Ok(())
}

#[tauri::command]
fn rename_todo(app: tauri::AppHandle, core: tauri::State<Shared>, id: String, title: String) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    rename_todo_item(&db, &id, &title)?;
    drop(db);
    changed(&app, &core);
    Ok(())
}
fn rename_todo_item(db: &Connection, id: &str, title: &str) -> Result<(), String> {
    let mut item = get(db, id)?;
    if item.kind != "todo" { return Err("This item is no longer a todo.".into()); }
    item.title = title.trim().into();
    validate(&item)?;
    put(db, &item)
}
#[cfg(test)]
fn complete_todo(db: &Connection, id: &str) -> Result<bool, String> {
    let mut item = get(db, id)?;
    if item.kind != "todo" {
        return Err("This item is no longer a to-do.".into());
    }
    if item.done {
        return Ok(false);
    }
    item.done = true;
    put(db, &item)?;
    Ok(true)
}

#[tauri::command]
fn start_timer(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    title: String,
    minutes: u32,
    project_id: String,
) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    start_timer_in(&db, title, minutes, project_id, None, &core.run, false)?;
    drop(db);
    changed(&app, &core);
    pet::cue(&app, pet_art::Cue::FocusStart);
    Ok(())
}
fn start_timer_in(
    db: &Connection,
    title: String,
    minutes: u32,
    project_id: String,
    parent_id: Option<String>,
    run: &str,
    focus: bool,
) -> Result<(), String> {
    if minutes == 0 || minutes > 1440 || title.len() > 240 {
        return Err("Timer duration must be 1–1440 minutes.".into());
    }
    let all = rows(db)?;
    if all.len() >= 1900 {
        return Err("Local item limit reached. Export and clear old entries first.".into());
    }
    if all
        .iter()
        .filter(|i| i.kind == "timer" && ["running", "paused"].contains(&i.state.as_str()))
        .count()
        >= 10
    {
        return Err("Finish a timer before adding another (limit 10).".into());
    }
    let duration = minutes as i64 * 60_000;
    let i = Item {
        id: new_id(),
        kind: "timer".into(),
        title: if title.trim().is_empty() {
            "Focus session".into()
        } else {
            title
        },
        created_at: now(),
        duration_ms: duration,
        remaining_ms: duration,
        due_at: now() + duration,
        started_tick: ticks(),
        run: run.into(),
        state: "running".into(),
        project_id,
        parent_id: parent_id.unwrap_or_default(),
        // Focus timers switch focus mode on while they run; plain /t timers do not.
        source: if focus { "focus".into() } else { String::new() },
        ..Default::default()
    };
    put(db, &i)
}
/// A focus session of `minutes` from the clock, the Focus page or a preset. Replaces nothing.
pub(crate) fn focus_minutes(app: &tauri::AppHandle, minutes: u32) -> Result<(), String> {
    let core = app.state::<Shared>();
    let db = core.db.lock().map_err(err)?;
    start_timer_in(&db, "Focus session".into(), minutes, String::new(), None, &core.run, true)?;
    drop(db);
    changed(app, &core);
    pet::cue(app, pet_art::Cue::FocusStart);
    Ok(())
}
#[tauri::command]
fn focus_settings(core: tauri::State<Shared>) -> Result<focus::FocusRules, String> {
    Ok(focus::load(&*core.db.lock().map_err(err)?))
}
#[tauri::command]
fn save_focus(app: tauri::AppHandle, core: tauri::State<Shared>, rules: focus::FocusRules) -> Result<focus::FocusRules, String> {
    let rules = focus::normalize(rules);
    focus::store(&*core.db.lock().map_err(err)?, &rules)?;
    changed(&app, &core);
    Ok(rules)
}
#[tauri::command]
fn focus_apps(core: tauri::State<Shared>) -> Result<Vec<focus::FocusApp>, String> {
    let saved = focus::load(&*core.db.lock().map_err(err)?).apps;
    Ok(focus::apps_on_screen(&saved))
}
#[tauri::command]
fn focus_quick_set(app: tauri::AppHandle, core: tauri::State<Shared>, name: String) -> Result<focus::FocusRules, String> {
    let (apps, sites) = focus::quick_set(&name).ok_or("Unknown quick set.")?;
    let db = core.db.lock().map_err(err)?;
    let mut rules = focus::load(&db);
    rules.apps.extend(apps.into_iter().map(String::from));
    rules.sites.extend(sites.into_iter().map(String::from));
    let rules = focus::normalize(rules);
    focus::store(&db, &rules)?;
    drop(db);
    changed(&app, &core);
    Ok(rules)
}
#[tauri::command]
fn start_focus_session(app: tauri::AppHandle, minutes: u32) -> Result<(), String> {
    focus_minutes(&app, minutes)
}
#[tauri::command]
fn timer_action(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    id: String,
    action: String,
) -> Result<(), String> {
    let db = core.db.lock().map_err(err)?;
    let mut i = get(&db, &id)?;
    if i.kind != "timer" {
        return Err("Not a timer.".into());
    }
    let cue = match action.as_str() {
        "pause" if i.state == "running" => {
            i.remaining_ms = remaining(&i, now(), ticks(), &core.run);
            i.state = "paused".into();
            pet_art::Cue::FocusPause
        }
        "resume" if i.state == "paused" => {
            i.state = "running".into();
            i.due_at = now() + i.remaining_ms;
            i.started_tick = ticks();
            i.run = core.run.clone();
            pet_art::Cue::FocusResume
        }
        "reset" => {
            i.state = "paused".into();
            i.remaining_ms = i.duration_ms;
            pet_art::Cue::FocusPause
        }
        _ => return Err("Timer action is not valid for its current state.".into()),
    };
    put(&db, &i)?;
    drop(db);
    changed(&app, &core);
    pet::cue(&app, cue);
    Ok(())
}
#[tauri::command]
fn set_theme(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    theme: String,
) -> Result<(), String> {
    if !["dark", "light", "system"].contains(&theme.as_str()) {
        return Err("Unknown theme".into());
    }
    core.db.lock().map_err(err)?.execute("INSERT INTO settings(key,value) VALUES('theme',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[theme]).map_err(err)?;
    changed(&app, &core);
    Ok(())
}
#[tauri::command]
fn set_quiet_mode(app:tauri::AppHandle,core:tauri::State<Shared>,enabled:bool)->Result<(),String>{
    core.db.lock().map_err(err)?.execute("INSERT INTO settings(key,value) VALUES('quiet_mode',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",[enabled.to_string()]).map_err(err)?;
    pet::set_quiet(&app,enabled);changed(&app,&core);Ok(())
}
#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.is_absolute() || !p.exists() {
        return Err("This local path does not exist. Update it in Projects.".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        Command::new("explorer.exe")
            .arg(p)
            .creation_flags(0x08000000)
            .spawn()
            .map_err(err)?;
    }
    Ok(())
}
#[derive(Serialize)]
struct SearchResult {
    name: String,
    path: String,
    folder: bool,
}
#[tauri::command]
async fn search_folder(root: String, query: String) -> Result<Vec<SearchResult>, String> {
    tauri::async_runtime::spawn_blocking(move || search_directory(root, query))
        .await
        .map_err(err)?
}
fn search_directory(root: String, query: String) -> Result<Vec<SearchResult>, String> {
    search_directory_kind(root, query, false)
}
fn search_directory_kind(
    root: String,
    query: String,
    folders_only: bool,
) -> Result<Vec<SearchResult>, String> {
    if query.chars().count() < 2 {
        return Ok(vec![]);
    }
    let p = Path::new(&root);
    if !p.is_absolute() || !p.is_dir() {
        return Err("Select an existing project directory first.".into());
    }
    let q = query.to_lowercase();
    let mut out = vec![];
    // Deliberately one directory only: no invisible recursive disk scan.
    for entry in std::fs::read_dir(p).map_err(err)?.take(2000) {
        let e = entry.map_err(err)?;
        let name = e.file_name().to_string_lossy().to_string();
        if name.to_lowercase().contains(&q) {
            let folder = e.file_type().map_err(err)?.is_dir();
            if folders_only && !folder {
                continue;
            }
            out.push(SearchResult {
                name,
                path: e.path().display().to_string(),
                folder,
            });
            if out.len() == 50 {
                break;
            }
        }
    }
    Ok(out)
}
#[tauri::command]
fn stage_paths(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    paths: Vec<String>,
) -> Result<(), String> {
    if paths.len() > 20 {
        return Err("Drop at most 20 paths at once.".into());
    }
    let mut db = core.db.lock().map_err(err)?;
    let all = rows(&db)?;
    if all.len() + paths.len() > 1900 {
        return Err("Local item limit reached.".into());
    }
    if all.iter().filter(|i| i.kind == "shelf").count() + paths.len() > 50 {
        return Err("Shelf limit is 50 entries.".into());
    }
    let mut staged = vec![];
    for path in paths {
        let p = Path::new(&path);
        if !p.is_absolute() || !p.exists() {
            return Err("A dropped path no longer exists.".into());
        }
        staged.push(Item {
            id: new_id(),
            kind: "shelf".into(),
            title: clip_title(
                &p.file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_else(|| p.display().to_string()),
            ),
            path,
            created_at: now(),
            ..Default::default()
        });
    }
    let tx = db.transaction().map_err(err)?;
    let pinned: Vec<String> = staged.iter().map(|i| i.path.clone()).collect();
    for i in staged {
        put(&tx, &i)?;
    }
    drop_recent(&tx, &pinned)?;
    tx.commit().map_err(err)?;
    drop(db);
    changed(&app, &core);
    Ok(())
}
#[tauri::command]
fn export_backup(core: tauri::State<Shared>) -> Result<String, String> {
    let db = core.db.lock().map_err(err)?;
    let mut items = rows(&db)?;
    for i in &mut items {
        if i.kind == "timer" && i.state == "running" {
            i.remaining_ms = remaining(i, now(), ticks(), &core.run);
            i.started_tick = ticks();
        }
    }
    serde_json::to_string(
        &serde_json::json!({"version":2,"items":items,"agentTasks":agents::backup(&db)?}),
    )
    .map_err(err)
}
#[tauri::command]
fn import_backup(
    app: tauri::AppHandle,
    core: tauri::State<Shared>,
    data: String,
) -> Result<usize, String> {
    if data.len() > 5 * 1024 * 1024 {
        return Err("Backup exceeds 5 MiB.".into());
    }
    let v: serde_json::Value = serde_json::from_str(&data).map_err(err)?;
    if v["version"] != 1 && v["version"] != 2 {
        return Err("Unsupported backup version.".into());
    }
    let items: Vec<Item> = serde_json::from_value(v["items"].clone()).map_err(err)?;
    if items.len() > 2000 {
        return Err("Backup item limit exceeded.".into());
    }
    let mut db = core.db.lock().map_err(err)?;
    let existing = rows(&db)?;
    let missing = items
        .iter()
        .filter(|i| !existing.iter().any(|e| e.id == i.id))
        .count();
    if existing.len() + missing > 2000 {
        return Err("Import would exceed the local item limit.".into());
    }
    for i in &items {
        validate(i)?;
        if i.id.is_empty() || i.id.len() > 128 {
            return Err("Invalid backup item identity.".into());
        }
    }
    let tx = db.transaction().map_err(err)?;
    let mut n = 0;
    for mut i in items {
        if existing.iter().any(|e| e.id == i.id) {
            continue;
        }
        if i.kind == "timer" && i.state == "running" {
            i.state = "paused".into();
            i.run.clear();
        }
        put(&tx, &i)?;
        n += 1;
    }
    n += agents::restore(&tx, &v["agentTasks"])?;
    tx.commit().map_err(err)?;
    drop(db);
    changed(&app, &core);
    let _ = app.emit("agent-changed", ());
    Ok(n)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Provider {
    id: String,
    installed: bool,
    path: String,
    description: String,
}
/// PATH parts joined in order, dropping repeats (Windows paths compare case-insensitively).
fn merge_paths(parts: &[std::ffi::OsString]) -> std::ffi::OsString {
    let mut seen = std::collections::HashSet::new();
    let dirs: Vec<PathBuf> = parts
        .iter()
        .flat_map(std::env::split_paths)
        .filter(|dir| !dir.as_os_str().is_empty())
        .filter(|dir| seen.insert(dir.to_string_lossy().trim_end_matches('\\').to_lowercase()))
        .collect();
    std::env::join_paths(dirs).unwrap_or_default()
}
fn registry_path(root: windows::Win32::System::Registry::HKEY, key: windows::core::PCWSTR) -> std::ffi::OsString {
    use windows::Win32::System::Registry::{RegGetValueW, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ};
    let mut buffer = vec![0u16; 32_768];
    let mut bytes = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(root, key, windows::core::w!("Path"), RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ, None,
            Some(buffer.as_mut_ptr().cast()), Some(&mut bytes))
    };
    if status.is_err() {
        return std::ffi::OsString::new();
    }
    let chars = (bytes as usize / 2).saturating_sub(1).min(buffer.len());
    std::ffi::OsString::from(String::from_utf16_lossy(&buffer[..chars]))
}
/// The process PATH was copied at launch; adding the user and machine PATH from the registry
/// lets an agent installed while Buddy runs be found without a restart.
fn fresh_path() -> std::ffi::OsString {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};
    merge_paths(&[
        std::env::var_os("PATH").unwrap_or_default(),
        registry_path(HKEY_CURRENT_USER, windows::core::w!("Environment")),
        registry_path(HKEY_LOCAL_MACHINE, windows::core::w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment")),
    ])
}
fn resolve_cli(name: &str) -> Option<PathBuf> {
    let env = fresh_path();
    for dir in std::env::split_paths(&env) {
        for suffix in [".exe", ".cmd", ""] {
            let p = dir.join(format!("{name}{suffix}"));
            if p.is_file() {
                if name == "codex" && suffix == ".cmd" {
                    let binary=dir.join("node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
                    if binary.is_file() {
                        return Some(binary);
                    }
                }
                return Some(p);
            }
        }
    }
    None
}
#[tauri::command]
fn providers() -> Vec<Provider> {
    ["codex", "agy"]
        .iter()
        .map(|name| {
            let path = resolve_cli(name);
            Provider {
                id: name.to_string(),
                installed: path.is_some(),
                path: path.map(|p| p.display().to_string()).unwrap_or_default(),
                description: if *name == "codex" {
                    "Read-only stored-session discovery; live desktop monitoring not verified."
                } else {
                    "ACP connection not implemented in this milestone."
                }
                .into(),
            }
        })
        .collect()
}

fn spawn_cli(path: &Path, args: &[&str]) -> Result<std::process::Child, String> {
    if path.extension().is_some_and(|s| s == "cmd") {
        return Err("Found a CLI shim, but no directly manageable native executable. Install a supported native CLI to avoid orphan workers.".into());
    }
    let mut c = Command::new(path);
    c.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c.spawn().map_err(err)
}
#[tauri::command]
async fn codex_sessions(core: tauri::State<'_, Shared>) -> Result<serde_json::Value, String> {
    features::require_codex_chats()?;
    let owned = core.inner().clone();
    codex_read(owned,"thread/list",serde_json::json!({"limit":25,"useStateDbOnly":true,"sourceKinds":["cli","vscode","appServer"],"sortKey":"updated_at"})).await
}
#[tauri::command]
async fn codex_models(core: tauri::State<'_, Shared>) -> Result<serde_json::Value, String> {
    codex_read(
        core.inner().clone(),
        "model/list",
        serde_json::json!({"limit":100,"includeHidden":false}),
    )
    .await
}
async fn codex_read(
    owned: Shared,
    method: &'static str,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move||{
        let path=resolve_cli("codex").ok_or("Codex CLI was not found in PATH.")?;
        static READING:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
        if READING.swap(true,std::sync::atomic::Ordering::SeqCst){return Err("A catalog read is already running.".into());}
        struct CatalogGuard;impl Drop for CatalogGuard{fn drop(&mut self){READING.store(false,std::sync::atomic::Ordering::SeqCst);}}
        let _catalog=CatalogGuard;
        let mut workers=owned.workers.lock().map_err(err)?;
        let child=Arc::new(Mutex::new(spawn_cli(&path,&["app-server"])?));workers.push(child.clone());drop(workers);
        let result=(||->Result<serde_json::Value,String>{
            let mut process=child.lock().map_err(err)?;let mut input=process.stdin.take().ok_or("Cannot open Codex input")?;let output=process.stdout.take().ok_or("Cannot open Codex output")?;drop(process);
            let (tx,rx)=std::sync::mpsc::sync_channel(20);
            std::thread::spawn(move||{let mut reader=BufReader::new(output);loop{let mut bytes=vec![];match reader.by_ref().take(1024*1024+1).read_until(b'\n',&mut bytes){Ok(0)|Err(_)=>break,Ok(_)=>{if bytes.len()>1024*1024{let _=tx.try_send(Err("Codex frame exceeded 1 MiB.".to_string()));break}if tx.send(serde_json::from_slice::<serde_json::Value>(&bytes).map_err(err)).is_err(){break}}}}});
            let send=|input:&mut std::process::ChildStdin,v:serde_json::Value|->Result<(),String>{writeln!(input,"{}",v).map_err(err)?;input.flush().map_err(err)};
            let receive=|id:i64|->Result<serde_json::Value,String>{let deadline=std::time::Instant::now()+Duration::from_secs(12);for _ in 0..50{let left=deadline.saturating_duration_since(std::time::Instant::now());let v=rx.recv_timeout(left).map_err(|_|"Codex did not respond within 12 seconds.".to_string())??;if v["id"].as_i64()==Some(id){if !v["error"].is_null(){return Err(format!("Codex protocol: {}",v["error"]))}return Ok(v["result"].clone())}}Err("Too many unexpected Codex messages.".into())};
            send(&mut input,serde_json::json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"desktop_buddy","version":"0.1.0"},"capabilities":{"experimentalApi":false}}}))?;receive(1)?;
            send(&mut input,serde_json::json!({"method":"initialized"}))?;
            send(&mut input,serde_json::json!({"id":2,"method":method,"params":params}))?;
            receive(2)
        })();if let Ok(mut p)=child.lock(){let _=p.kill();let _=p.wait();}if let Ok(mut workers)=owned.workers.lock(){workers.retain(|w|!Arc::ptr_eq(w,&child));}result
    }).await.map_err(err)?
}

fn show_panel(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    if let Some(cfg) = app.config().app.windows.first() {
        match tauri::WebviewWindowBuilder::from_config(app, cfg).and_then(|b| b.build()) {
            Ok(w) => {
                surfaces::retain(app,&w);
                let _ = w.set_focus();
            }
            Err(e) => {
                if let Some(c) = app.try_state::<Shared>() {
                    if let Ok(mut warning) = c.warning.lock() {
                        *warning = Some(format!("Could not open panel: {e}"));
                    }
                }
            }
        }
    }
}
fn request_quit(app: &tauri::AppHandle) {
    if let Some(core) = app.try_state::<Shared>() {
        if core.agents.lock().map(|a| !a.is_empty()).unwrap_or(true) {
            if let Ok(mut w) = core.warning.lock() {
                *w=Some("A managed Codex connection is attached. End it in Activity before quitting. Closing the panel keeps the connection running.".into());
            }
            show_panel(app);
            let _ = app.emit("data-changed", ());
            return;
        }
    }
    app.exit(0);
}
fn scheduler(app: tauri::AppHandle, core: Shared) {
    std::thread::spawn(move || loop {
        let generation = core.revision.lock().unwrap_or_else(|p| p.into_inner());
        let mut delay = Duration::from_secs(3600);
        let mut fired = vec![];
        let mut reminder_due = false;
        if let Ok(mut db) = core.db.lock() {
            if let Ok(items) = rows(&db) {
                if let Ok(tx) = db.transaction() {
                    let mut successful = true;
                    for mut i in items {
                        let wait = if i.kind == "timer" && i.state == "running" {
                            Some(remaining(&i, now(), ticks(), &core.run))
                        } else if i.kind == "reminder" && !i.done {
                            Some(i.due_at - now())
                        } else {
                            None
                        };
                        if let Some(ms) = wait {
                            if ms <= 0 {
                                if i.kind == "timer" {
                                    i.state = "finished".into();
                                    i.remaining_ms = 0;
                                } else {
                                    i.done = true;
                                }
                                let a = Item {
                                    id: format!("due-{}", i.id),
                                    kind: "attention".into(),
                                    title: i.title.clone(),
                                    created_at: now(),
                                    source: if i.kind == "timer" {
                                        "Timer finished"
                                    } else {
                                        "Reminder due"
                                    }
                                    .into(),
                                    ..Default::default()
                                };
                                if put(&tx, &i).and_then(|_| put(&tx, &a)).is_err() {
                                    successful = false;
                                    break;
                                }
                                reminder_due |= i.kind == "reminder";
                                fired.push(a.title);
                            } else {
                                delay = delay
                                    .min(Duration::from_millis(ms as u64))
                                    .min(Duration::from_secs(30));
                            }
                        }
                    }
                    if !successful || tx.commit().is_err() {
                        fired.clear();
                        delay = Duration::from_secs(30);
                        if let Ok(mut w) = core.warning.lock() {
                            *w=Some("Could not persist alerts: local storage is full or unavailable. Export and clear old items, and check disk space.".into())
                        }
                    }
                }
            }
        }
        if !fired.is_empty() {
            pet::refresh_indicators(&app);
            let cue = if reminder_due { pet_art::Cue::ReminderDue } else { pet_art::Cue::FocusDone };
            pet::cue(&app, cue);
            let _ = app.emit("data-changed", ());
            let body = if fired.len() == 1 {
                fired[0].clone()
            } else {
                format!(
                    "{} items need your attention. Open Desktop Buddy.",
                    fired.len()
                )
            };
            if !pet::quiet(&app) && app
                .notification()
                .builder()
                .title("Desktop Buddy")
                .body(body)
                .show()
                .is_err()
            {
                if let Ok(mut w) = core.warning.lock() {
                    *w = Some(
                        "Windows notification delivery failed. Items remain in Needs me.".into(),
                    )
                }
            }
        }
        let _guard = core
            .wake
            .wait_timeout(generation, delay)
            .unwrap_or_else(|p| p.into_inner());
    });
}
fn initialize(path: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(path).map_err(err)?;
    let db = Connection::open(path.join("buddy.sqlite3")).map_err(err)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA busy_timeout=3000; CREATE TABLE IF NOT EXISTS items(id TEXT PRIMARY KEY,kind TEXT NOT NULL,created INTEGER NOT NULL,payload TEXT NOT NULL); CREATE INDEX IF NOT EXISTS items_kind ON items(kind); CREATE TABLE IF NOT EXISTS settings(key TEXT PRIMARY KEY,value TEXT NOT NULL); PRAGMA user_version=1;").map_err(err)?;
    agents::initialize(&db)?;
    Ok(db)
}
fn main() {
    tauri::Builder::default()
        .manage(navigation::Navigation::default())
        .manage(surfaces::Surfaces::default())
        .manage(held_preview::Preview::default())
        .manage(Arc::new(browser_fill::BrowserState::default()))
        .manage(Arc::new(screen_helper::ScreenState::default()))
        .manage(Arc::new(warm_ai::WarmState::default()))
        .manage(Arc::new(claude_chat::ClaudeState::default()))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|a| a == "--quit") {
                request_quit(app)
            } else if args.iter().any(|a| a == "--close-panel") {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.close();
                }
            } else if args.iter().any(|a| a == "--commands") {
                let _ = pet::pet_commands(app.clone());
            } else if args.iter().any(|a| a == "--close-commands") {
                let _ = pet::close_commands(app.clone());
            } else {
                if args.iter().any(|a| a == "--panel") {
                    show_panel(app)
                } else {
                    let _ = pet::pet_show(app.clone());
                }
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, _, event| {
                    if event.state() == ShortcutState::Pressed {
                        if pet::pet_commands(app.clone()).is_err() {
                            show_panel(app)
                        }
                    }
                })
                .build(),
        )
        .invoke_handler(tauri::generate_handler![
            snapshot,
            pin_recent,
            set_pet,
            focus_settings,
            save_focus,
            focus_apps,
            focus_quick_set,
            start_focus_session,
            set_hotkey,
            diagnostics,
            todo_open,
            set_focus,
            start_focus,
            screen_helper::screen_capture,
            screen_helper::quick_answer,
            screen_helper::screen_result,
            screen_helper::bubble_present,
            screen_helper::bubble_followup,
            screen_helper::ai_prepare,
            screen_helper::bubble_dismiss,
            screen_helper::screen_explain,
            screen_helper::screen_clear,
            screen_helper::screen_cancel,
            browser_fill::browser_helper_files,
            browser_fill::browser_connections,
            browser_fill::browser_capture,
            browser_fill::browser_generate,
            browser_fill::browser_apply,
            browser_fill::browser_cancel,
            navigation::bubble_anchor,
            navigation::panel_navigation,
            navigation::acknowledge_navigation,
            save_item,
            remove_item,
            undo_remove,
            snooze_item,
            toggle_item,
            rename_todo,
            start_timer,
            timer_action,
            set_theme,
            set_quiet_mode,
            held_preview::held_preview_read,
            held_preview::held_preview_open,
            open_path,
            search_folder,
            stage_paths,
            export_backup,
            import_backup,
            providers,
            chat_bubble::kitty_chats,
            chat_bubble::kitty_chat_send,
            codex_sessions,
            codex_models,
            agents::agent_snapshot,
            agents::agent_start,
            agents::agent_respond,
            agents::agent_cancel,
            agents::agent_remove,
            agents::agent_seen,
            agents::agent_todo,
            pet::pet_show,
            pet::pet_hide,
            pet::pet_hold,
            pet::pet_copy,
            pet::pet_commands,
            pet::pet_status
        ])
        .setup(|app| {
            if std::env::args()
                .any(|a| a == "--quit" || a == "--close-panel" || a == "--close-commands")
            {
                app.handle().exit(0);
                return Ok(());
            }
            let data = if let Some(p) = std::env::var_os("BUDDY_DATA_DIR") {
                let path = PathBuf::from(p);
                if !path.is_absolute() {
                    return Err("BUDDY_DATA_DIR must be absolute".into());
                }
                path
            } else {
                app.path().app_local_data_dir()?
            };
            let db = initialize(&data).map_err(std::io::Error::other)?;
            let core = Arc::new(Core {
                db: Mutex::new(db),
                revision: Mutex::new(0),
                wake: Condvar::new(),
                run: new_id(),
                data_path: data,
                warning: Mutex::new(None),
                workers: Mutex::new(vec![]),
                agents: Mutex::new(std::collections::HashMap::new()),
                undo: Mutex::new(None),
            });
            autostart::refresh();
            app.manage(core.clone());
            diag::install_panic_hook(core.data_path.join("buddy.log"));
            surfaces::start(app.handle().clone());
            let mut unavailable = Vec::new();
            let chosen = core.db.lock().map(|db| saved_hotkey(&db)).unwrap_or_else(|_| HOTKEYS[0].into());
            for shortcut in ["Ctrl+Alt+P".to_string(), chosen] {
                // The plugin's error is a Debug dump; the only actionable fact is which key is taken.
                if app.global_shortcut().register(shortcut.as_str()).is_err() {
                    unavailable.push(shortcut);
                }
            }
            if !unavailable.is_empty() {
                *core.warning.lock().unwrap() = Some(format!(
                    "{} is already used by another app, so Buddy can't claim it. Open Buddy from the tray instead.",
                    unavailable.join(" and ")
                ));
            }
            let mut pixels = vec![0u8; 32 * 32 * 4];
            for y in 5..27 {
                for x in 5..27 {
                    let n = (y * 32 + x) * 4;
                    let accent = (10..14).contains(&x) || (18..22).contains(&x);
                    pixels[n..n + 4].copy_from_slice(if accent {
                        &[220, 186, 252, 255]
                    } else {
                        &[46, 46, 43, 255]
                    });
                }
            }
            let tray = TrayIconBuilder::new()
                .icon(tauri::image::Image::new_owned(pixels, 32, 32))
                .tooltip("Desktop Buddy · Ctrl+Alt+P")
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "recovery-open" => show_panel(app),
                    "recovery-quit" => request_quit(app),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(
                        event,
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                    ) {
                        show_panel(tray.app_handle())
                    } else if matches!(event, TrayIconEvent::Click {
                        button: MouseButton::Right,
                        button_state: MouseButtonState::Up,
                        ..
                    }) && tray.app_handle().try_state::<Arc<pet::Control>>().is_some()
                        && pet::pet_menu(tray.app_handle()).is_err() {
                        show_panel(tray.app_handle())
                    }
                })
                .build(app)?;
            scheduler(app.handle().clone(), core);
            let tray_only = std::env::args().any(|a| a == "--tray");
            match pet::start(app.handle().clone(), !tray_only) {
                Ok(control) => {
                    app.manage(control);
                    pet::greet_later(app.handle().clone());
                    fullscreen::install(app.handle().clone());
                    changed(app.handle(), &app.state::<Shared>());
                }
                Err(e) => {
                    let open = MenuItem::with_id(app, "recovery-open", "Open Desktop Buddy", true, None::<&str>)?;
                    let quit = MenuItem::with_id(app, "recovery-quit", "Quit (reminders stop)", true, None::<&str>)?;
                    tray.set_menu(Some(Menu::with_items(app, &[&open, &quit])?))?;
                    if let Some(c) = app.try_state::<Shared>() {
                        *c.warning.lock().unwrap() = Some(format!(
                            "Pet unavailable: {e}. Tools remain available from the tray."
                        ));
                    }
                    if !tray_only {
                        show_panel(app.handle());
                    }
                }
            }
            crate::navigation::prepare(app.handle());
            if std::env::args().any(|a| a == "--panel") {
                show_panel(app.handle());
            }
            if std::env::args().any(|a| a == "--commands") {
                let _ = pet::pet_commands(app.handle().clone());
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("Desktop Buddy could not start")
        .run(|app, event| match event {
            tauri::RunEvent::ExitRequested {
                code: None, api, ..
            } => api.prevent_exit(),
            tauri::RunEvent::Exit => {
                if let Some(warm)=app.try_state::<Arc<warm_ai::WarmState>>() {warm.stop();}
                pet::stop(app);
                if let Some(core) = app.try_state::<Shared>() {
                    if let Ok(workers) = core.workers.lock() {
                        for worker in workers.iter() {
                            if let Ok(mut p) = worker.lock() {
                                let _ = p.kill();
                                let _ = p.wait();
                            }
                        }
                    }
                }
            }
            _ => {}
        });
}

/// Creates what a reminder/timer/todo command describes and returns a one-line confirmation.
/// Shared by the bar and the chat so both validate and save the same way.
pub(crate) fn apply_command(
    app: &tauri::AppHandle,
    command: commands::Command,
) -> Result<String, String> {
    use commands::Command as C;
    let core = || app.state::<Shared>();
    let remind = |due_at: i64, title: String| {
        save_item(
            app.clone(),
            core(),
            Item {
                kind: "reminder".into(),
                title: title.clone(),
                due_at,
                ..Default::default()
            },
        )
        .map(|_| {
            let minute = (local_ms_of_day() + (due_at - now())).rem_euclid(DAY_MS) / 60_000;
            format!("Reminder set for {} · {title}", clock_label(minute as u32))
        })
    };
    match command {
        C::Timer { minutes, title } => {
            start_timer(app.clone(), core(), title.clone(), minutes, String::new())
                .map(|_| format!("Timer started · {minutes} min · {title}"))
        }
        C::Todo(title) => save_item(
            app.clone(),
            core(),
            Item {
                kind: "todo".into(),
                title: title.clone(),
                ..Default::default()
            },
        )
        .map(|_| format!("Todo saved · {title}")),
        C::Reminder { minutes, title } => remind(now() + minutes as i64 * 60_000, title),
        C::ReminderAt {
            hour,
            minute,
            twelve_hour,
            title,
        } => remind(
            now() + until_clock(local_ms_of_day(), hour, minute, twelve_hour),
            title,
        ),
        _ => Err("Complete the command first.".into()),
    }
}
const DAY_MS: i64 = 86_400_000;
pub(crate) fn local_ms_of_day() -> i64 {
    let mut t = windows_sys::Win32::Foundation::SYSTEMTIME::default();
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    ((t.wHour as i64 * 60 + t.wMinute as i64) * 60 + t.wSecond as i64) * 1000 + t.wMilliseconds as i64
}
/// Milliseconds from `now_ms` (local time of day) to the next hour:minute. A bare "5:30" may mean
/// 05:30 or 17:30, so the sooner of the two wins. Never zero: "now" means tomorrow.
fn until_clock(now_ms: i64, hour: u32, minute: u32, twelve_hour: bool) -> i64 {
    let delta = |h: u32| {
        let d = ((h * 60 + minute) as i64 * 60_000 - now_ms).rem_euclid(DAY_MS);
        if d == 0 {
            DAY_MS
        } else {
            d
        }
    };
    if twelve_hour {
        delta(hour % 12).min(delta(hour % 12 + 12))
    } else {
        delta(hour)
    }
}
pub(crate) fn clock_label(minute_of_day: u32) -> String {
    let (h, m) = (minute_of_day / 60 % 24, minute_of_day % 60);
    let twelve = if h % 12 == 0 { 12 } else { h % 12 };
    format!("{twelve}:{m:02} {}", if h < 12 { "am" } else { "pm" })
}
#[cfg(test)]
mod clock_tests {
    use super::*;
    #[test]
    fn clock_reminders_pick_the_next_occurrence() {
        let at = |h: i64, m: i64| (h * 60 + m) * 60_000;
        assert_eq!(until_clock(at(14, 0), 17, 0, false), at(3, 0));
        assert_eq!(until_clock(at(14, 0), 5, 30, true), at(3, 30));
        assert_eq!(until_clock(at(4, 0), 5, 30, true), at(1, 30));
        assert_eq!(until_clock(at(18, 0), 17, 0, false), at(23, 0));
        assert_eq!(until_clock(at(17, 0), 17, 0, false), DAY_MS);
        assert_eq!(until_clock(at(23, 0), 12, 0, true), at(1, 0));
        assert_eq!(clock_label(17 * 60), "5:00 pm");
        assert_eq!(clock_label(5), "12:05 am");
        assert_eq!(clock_label(12 * 60 + 30), "12:30 pm");
    }
}
#[cfg(test)]
mod storage_tests {
    use super::*;
    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE items(id TEXT PRIMARY KEY,kind TEXT NOT NULL,created INTEGER NOT NULL,payload TEXT NOT NULL);").unwrap();
        db
    }
    fn alert_for(original: &Item, source: &str) -> Item {
        Item {
            id: format!("due-{}", original.id),
            kind: "attention".into(),
            title: original.title.clone(),
            created_at: 5,
            source: source.into(),
            ..Default::default()
        }
    }
    #[test]
    fn focus_matches_only_today_and_open_todos() {
        let todo = Item { id: "t1".into(), kind: "todo".into(), title: "Essay".into(), ..Default::default() };
        let items = vec![todo.clone()];
        assert_eq!(focus_for_today(Some("t1|2026-11-24"), "2026-11-24", &items).map(|i| i.id), Some("t1".into()));
        assert!(focus_for_today(Some("t1|2026-11-24"), "2026-11-25", &items).is_none());
        assert!(focus_for_today(Some("gone|2026-11-24"), "2026-11-24", &items).is_none());
        let done = vec![Item { done: true, ..todo }];
        assert!(focus_for_today(Some("t1|2026-11-24"), "2026-11-24", &done).is_none());
        assert!(focus_for_today(None, "2026-11-24", &items).is_none());
    }
    #[test]
    fn start_focus_links_the_timer() {
        let db = database();
        start_timer_in(&db, "Essay".into(), 25, String::new(), Some("t1".into()), "run", true).unwrap();
        let timer = rows(&db).unwrap().into_iter().find(|i| i.kind == "timer").unwrap();
        assert_eq!(timer.parent_id, "t1");
        assert_eq!(timer.duration_ms, 1_500_000);
        assert_eq!(timer.state, "running");
    }
    #[test]
    fn fresh_path_merges_without_duplicates() {
        use std::ffi::OsString;
        let merged = merge_paths(&[OsString::from("C:\\a;C:\\b"), OsString::from("c:\\B;C:\\c"), OsString::new()]);
        let parts: Vec<_> = std::env::split_paths(&merged).collect();
        assert_eq!(parts, vec![PathBuf::from("C:\\a"), PathBuf::from("C:\\b"), PathBuf::from("C:\\c")]);
    }
    #[test]
    fn a_pinned_path_leaves_recent() {
        let db = database();
        upsert_recent(&db, &["C:/a.txt".into(), "C:/b.txt".into()], 0).unwrap();
        drop_recent(&db, &["C:/a.txt".into()]).unwrap();
        assert_eq!(recents(&db).iter().map(|i| i.path.as_str()).collect::<Vec<_>>(), vec!["C:/b.txt"]);
        let file = std::env::temp_dir().join("buddy-recent-dup-test.txt");
        std::fs::write(&file, "x").unwrap();
        let path = file.display().to_string();
        put(&db, &Item { id: "s".into(), kind: "shelf".into(), title: "dup".into(), path: path.clone(), ..Default::default() }).unwrap();
        put(&db, &Item { id: "r".into(), kind: "recent".into(), title: "dup".into(), path: path.clone(), ..Default::default() }).unwrap();
        pin(&db, "r").unwrap();
        assert_eq!(rows(&db).unwrap().iter().filter(|i| i.path == path).count(), 1);
        let _ = std::fs::remove_file(file);
    }
    #[test]
    fn hotkey_presets_only() {
        assert!(valid_hotkey("Ctrl+Alt+Space"));
        assert!(valid_hotkey("Alt+Shift+K"));
        assert!(!valid_hotkey("Win+L"));
        assert!(!valid_hotkey(""));
    }
    #[test]
    fn windows_have_accessible_names() {
        assert!(pet::PET_TITLE.contains("Kitty"));
        assert!(bar::BAR_TITLE.contains("Kitty"));
    }
    fn recents(db: &Connection) -> Vec<Item> {
        rows(db).unwrap().into_iter().filter(|i| i.kind == "recent").collect()
    }
    #[test]
    fn recent_upsert_refreshes_instead_of_duplicating() {
        let db = database();
        upsert_recent(&db, &["C:/a.txt".into()], 0).unwrap();
        upsert_recent(&db, &["C:/a.txt".into()], 10).unwrap();
        let rows = recents(&db);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].created_at, 10);
        assert_eq!(rows[0].title, "a.txt");
    }
    #[test]
    fn recent_expires_after_an_hour() {
        let db = database();
        upsert_recent(&db, &["C:/a.txt".into()], 0).unwrap();
        prune_recent(&db, 3_600_000).unwrap();
        assert_eq!(recents(&db).len(), 1);
        prune_recent(&db, 3_600_001).unwrap();
        assert!(recents(&db).is_empty());
    }
    #[test]
    fn recent_caps_at_twenty() {
        let db = database();
        for t in 0..25 {
            upsert_recent(&db, &[format!("C:/f{t}.txt")], t).unwrap();
        }
        let rows = recents(&db);
        assert_eq!(rows.len(), 20);
        assert!(rows.iter().all(|i| i.created_at >= 5));
    }
    #[test]
    fn pinned_path_is_not_noted_recent() {
        let db = database();
        put(&db, &Item { id: "s".into(), kind: "shelf".into(), title: "a.txt".into(), path: "C:/a.txt".into(), ..Default::default() }).unwrap();
        upsert_recent(&db, &["C:/a.txt".into()], 0).unwrap();
        assert!(recents(&db).is_empty());
    }
    #[test]
    fn pin_recent_moves_to_shelf() {
        let db = database();
        let file = std::env::temp_dir().join("buddy-recent-pin-test.txt");
        std::fs::write(&file, "x").unwrap();
        let path = file.display().to_string();
        upsert_recent(&db, &[path.clone(), "C:/missing/gone.txt".into()], 0).unwrap();
        let id = |p: &str| recents(&db).into_iter().find(|i| i.path == p).unwrap().id;
        let missing = id("C:/missing/gone.txt");
        pin(&db, &id(&path)).unwrap();
        assert!(recents(&db).iter().all(|i| i.path != path));
        assert!(rows(&db).unwrap().iter().any(|i| i.kind == "shelf" && i.path == path));
        assert_eq!(pin(&db, &missing), Err("A dropped path no longer exists.".into()));
        let _ = std::fs::remove_file(file);
    }
    #[test]
    fn snoozing_a_reminder_alert_reopens_the_same_reminder_and_drops_the_alert() {
        let mut db = database();
        let reminder = Item { id: "r1".into(), kind: "reminder".into(), title: "Call home".into(), done: true, due_at: 1_000, created_at: 1, ..Default::default() };
        put(&db, &reminder).unwrap();
        put(&db, &alert_for(&reminder, "Reminder due")).unwrap();
        snooze_alert(&mut db, "due-r1", 10, 50_000).unwrap();
        let reopened = get(&db, "r1").unwrap();
        assert!(!reopened.done);
        assert_eq!(reopened.due_at, 50_000 + 600_000);
        assert!(get(&db, "due-r1").is_err());
        assert_eq!(rows(&db).unwrap().len(), 1);
    }
    #[test]
    fn snoozing_a_timer_alert_creates_a_reminder_with_the_timer_title() {
        let mut db = database();
        let timer = Item { id: "t1".into(), kind: "timer".into(), title: "Deep work".into(), state: "finished".into(), created_at: 1, ..Default::default() };
        put(&db, &timer).unwrap();
        put(&db, &alert_for(&timer, "Timer finished")).unwrap();
        snooze_alert(&mut db, "due-t1", 60, 0).unwrap();
        let items = rows(&db).unwrap();
        let reminder = items.iter().find(|i| i.kind == "reminder").unwrap();
        assert_eq!((reminder.title.as_str(), reminder.due_at, reminder.done), ("Deep work", 3_600_000, false));
        assert_eq!(get(&db, "t1").unwrap().state, "finished");
        assert!(get(&db, "due-t1").is_err());
    }
    #[test]
    fn snooze_rejects_bad_lengths_and_non_alerts_without_changing_data() {
        let mut db = database();
        let todo = Item { id: "due-x".into(), kind: "todo".into(), title: "Not an alert".into(), created_at: 1, ..Default::default() };
        put(&db, &todo).unwrap();
        assert!(snooze_alert(&mut db, "due-x", 10, 0).is_err());
        assert!(snooze_alert(&mut db, "due-x", 0, 0).is_err());
        assert!(snooze_alert(&mut db, "due-x", 1441, 0).is_err());
        assert!(snooze_alert(&mut db, "missing", 10, 0).is_err());
        assert_eq!(rows(&db).unwrap().len(), 1);
    }
    #[test]
    fn undo_restores_a_removed_item_only_inside_the_window() {
        let db = database();
        let todo = Item { id: "a".into(), kind: "todo".into(), title: "Keep me".into(), created_at: 1, ..Default::default() };
        assert!(restore_removed(&db, Some((todo.clone(), 0)), UNDO_MS + 1).is_err());
        assert!(restore_removed(&db, None, 0).is_err());
        restore_removed(&db, Some((todo.clone(), 0)), UNDO_MS).unwrap();
        assert_eq!(get(&db, "a").unwrap().title, "Keep me");
        restore_removed(&db, Some((todo, 0)), 1).unwrap();
        assert_eq!(rows(&db).unwrap().len(), 1);
    }
    #[test]
    fn completing_a_stale_todo_keeps_its_latest_data_and_never_reopens_it() {
        let db = database();
        let item = Item {
            id: "todo".into(),
            kind: "todo".into(),
            title: "Updated after the menu opened".into(),
            note: "Keep this note".into(),
            ..Default::default()
        };
        put(&db, &item).unwrap();
        assert!(complete_todo(&db, &item.id).unwrap());
        rename_todo_item(&db, &item.id, "Renamed while checked").unwrap();
        assert!(get(&db, &item.id).unwrap().done);
        rename_todo_item(&db, &item.id, &item.title).unwrap();
        assert!(!complete_todo(&db, &item.id).unwrap());
        let completed = get(&db, &item.id).unwrap();
        assert!(completed.done);
        assert_eq!(completed.title, item.title);
        assert_eq!(completed.note, item.note);
        db.execute("DELETE FROM items WHERE id=?1", [&item.id]).unwrap();
        assert!(complete_todo(&db, &item.id).is_err());
        assert!(rows(&db).unwrap().is_empty());
        put(&db, &Item { kind: "reminder".into(), ..item }).unwrap();
        assert!(complete_todo(&db, "todo").is_err());
        assert!(!get(&db, "todo").unwrap().done);
    }
    #[test]
    fn updates_preserve_one_identity_and_export_roundtrips() {
        let db = database();
        let mut i = Item {
            id: "one".into(),
            kind: "todo".into(),
            title: "before".into(),
            ..Default::default()
        };
        put(&db, &i).unwrap();
        i.title = "after".into();
        put(&db, &i).unwrap();
        let all = rows(&db).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].title, "after");
        let export = serde_json::to_string(&serde_json::json!({"version":1,"items":all})).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&export).unwrap();
        assert_eq!(parsed["items"][0]["id"], "one");
    }
    #[test]
    fn legacy_rows_are_never_silently_truncated() {
        let db = database();
        let tx = db.unchecked_transaction().unwrap();
        for n in 0..2001 {
            let i = Item {
                id: n.to_string(),
                kind: "todo".into(),
                title: "history".into(),
                ..Default::default()
            };
            tx.execute(
                "INSERT INTO items VALUES(?1,'todo',0,?2)",
                params![i.id, serde_json::to_string(&i).unwrap()],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(rows(&db).unwrap().len(), 2001);
        let i = Item {
            id: "new".into(),
            kind: "todo".into(),
            title: "overflow".into(),
            ..Default::default()
        };
        assert!(put(&db, &i).is_err());
    }
    #[test]
    fn payload_capacity_failure_does_not_replace_old_data() {
        let db = database();
        let original = Item {
            id: "one".into(),
            kind: "todo".into(),
            title: "keep".into(),
            ..Default::default()
        };
        put(&db, &original).unwrap();
        let oversized = Item {
            note: "a".repeat(3 * 1024 * 1024),
            ..original.clone()
        };
        assert!(put(&db, &oversized).is_err());
        assert_eq!(get(&db, "one").unwrap().title, "keep");
    }
    #[test]
    fn transaction_rolls_back_partial_batch() {
        let mut db = database();
        {
            let tx = db.transaction().unwrap();
            put(
                &tx,
                &Item {
                    id: "one".into(),
                    kind: "todo".into(),
                    title: "temporary".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        assert!(rows(&db).unwrap().is_empty());
    }
}
