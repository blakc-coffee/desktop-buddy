//! Focus mode: while a focus timer runs, chosen apps are minimized and chosen sites are blocked.
//! Rules live in the settings table; the active flag and rules are cached here so the window
//! hook can decide in microseconds. Nothing leaves the machine.
use crate::model::Item;
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct FocusRules {
    /// "block": listed apps are minimized. "allow": everything else is minimized.
    pub mode: String,
    /// Lower-case process names such as "discord.exe".
    pub apps: Vec<String>,
    /// Bare hosts such as "youtube.com"; blocked in the browser helper.
    pub sites: Vec<String>,
    /// 18+ site blocking: "off", "focus" (only during focus) or "always".
    pub adult: String,
}

/// Built-in guidance from what blockers such as Freedom, Cold Turkey and Opal put in their
/// default lists: chat, games and streaming apps are the usual distractions; editors, office,
/// notes, terminals and meeting apps are the usual work tools. Browsers are kept: sites are
/// blocked one by one instead.
const DISTRACTING: [&str; 17] = [
    "discord.exe", "whatsapp.exe", "whatsapp.root.exe", "telegram.exe", "messenger.exe",
    "steam.exe", "epicgameslauncher.exe", "riotclientservices.exe", "leagueclient.exe",
    "valorant.exe", "robloxplayerbeta.exe", "battle.net.exe", "xboxpcapp.exe", "netflix.exe",
    "tiktok.exe", "instagram.exe", "spotify.exe",
];
const WORK: [&str; 36] = [
    "code.exe", "cursor.exe", "devenv.exe", "idea64.exe", "pycharm64.exe", "clion64.exe",
    "webstorm64.exe", "rider64.exe", "studio64.exe", "windowsterminal.exe", "cmd.exe",
    "powershell.exe", "pwsh.exe", "winword.exe", "excel.exe", "powerpnt.exe", "onenote.exe",
    "outlook.exe", "acrord32.exe", "acrobat.exe", "notion.exe", "obsidian.exe", "figma.exe",
    "matlab.exe", "rstudio.exe", "zotero.exe", "notepad.exe", "notepad++.exe", "sumatrapdf.exe",
    "ms-teams.exe", "zoom.exe", "slack.exe", "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe",
];

/// "distracting" (suggest closing during focus), "work" (suggest keeping) or none.
pub fn app_hint(exe: &str) -> Option<&'static str> {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    if DISTRACTING.contains(&name.as_str()) {
        Some("distracting")
    } else if WORK.contains(&name.as_str()) {
        Some("work")
    } else {
        None
    }
}

/// Whether the 18+ block applies right now.
pub fn adult_blocked(rules: &FocusRules, focus_on: bool) -> bool {
    rules.adult == "always" || (rules.adult == "focus" && focus_on)
}

/// Never minimized, whatever the rules say: Buddy itself and the parts of Windows you need to
/// get around (Explorer, Start, Search, Task Manager, lock screen, input) and WebView2.
const ALWAYS_ALLOWED: [&str; 10] = [
    "desktop-buddy.exe", "explorer.exe", "searchhost.exe", "startmenuexperiencehost.exe",
    "shellexperiencehost.exe", "taskmgr.exe", "lockapp.exe", "textinputhost.exe",
    "msedgewebview2.exe", "applicationframehost.exe",
];
const LIMIT: usize = 200;

pub fn normalize(rules: FocusRules) -> FocusRules {
    let mut apps: Vec<String> = Vec::new();
    for app in rules.apps {
        let app = app.trim().to_lowercase();
        if app.ends_with(".exe") && app.len() <= 128 && !app.contains(['\\', '/']) && !apps.contains(&app) {
            apps.push(app);
        }
    }
    let mut sites: Vec<String> = Vec::new();
    for site in rules.sites {
        let host = site.trim().to_lowercase();
        let host = host.split("://").last().unwrap_or("").split(['/', '?', '#']).next().unwrap_or("");
        let host = host.strip_prefix("www.").unwrap_or(host).to_string();
        let valid = host.contains('.') && host.len() <= 253
            && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
        if valid && !sites.contains(&host) {
            sites.push(host);
        }
    }
    apps.truncate(LIMIT);
    sites.truncate(LIMIT);
    let adult = if matches!(rules.adult.as_str(), "focus" | "always") { rules.adult } else { "off".into() };
    FocusRules { mode: if rules.mode == "allow" { "allow".into() } else { "block".into() }, apps, sites, adult }
}

/// Whether a window of process `exe` (a path or a file name) should be minimized right now.
pub fn should_minimize(rules: &FocusRules, exe: &str) -> bool {
    let name = exe.rsplit(['\\', '/']).next().unwrap_or(exe).to_lowercase();
    if name.is_empty() || ALWAYS_ALLOWED.contains(&name.as_str()) {
        return false;
    }
    let listed = rules.apps.iter().any(|app| *app == name);
    if rules.mode == "allow" { !listed } else { listed }
}

/// Focus is on while a timer started as a focus session is running.
pub fn focus_active(items: &[Item]) -> bool {
    items.iter().any(|i| i.kind == "timer" && i.state == "running" && i.source == "focus")
}

/// When the latest running focus timer ends (epoch ms), so site blocks lift on time even if
/// Buddy quits while focus is on.
pub fn focus_until(items: &[Item]) -> i64 {
    items.iter().filter(|i| i.kind == "timer" && i.state == "running" && i.source == "focus").map(|i| i.due_at).max().unwrap_or(0)
}

/// Ready-made lists, in the spirit of other blockers' categories.
pub fn quick_set(name: &str) -> Option<(Vec<&'static str>, Vec<&'static str>)> {
    match name {
        "social" => Some((vec!["discord.exe", "whatsapp.exe", "telegram.exe"], vec!["instagram.com", "x.com", "twitter.com", "facebook.com", "reddit.com", "web.whatsapp.com"])),
        "video" => Some((vec!["netflix.exe", "vlc.exe"], vec!["youtube.com", "netflix.com", "twitch.tv", "primevideo.com", "hotstar.com"])),
        "games" => Some((vec!["steam.exe", "epicgameslauncher.exe", "riotclientservices.exe", "robloxplayerbeta.exe", "leagueclient.exe"], vec!["roblox.com", "store.steampowered.com", "chess.com"])),
        _ => None,
    }
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static RULES: Mutex<FocusRules> = Mutex::new(FocusRules { mode: String::new(), apps: Vec::new(), sites: Vec::new(), adult: String::new() });

pub fn active() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}
pub fn minimize_for(exe: &str) -> bool {
    active() && RULES.lock().is_ok_and(|rules| should_minimize(&rules, exe))
}

pub fn load(db: &rusqlite::Connection) -> FocusRules {
    db.query_row("SELECT value FROM settings WHERE key='focus_rules'", [], |row| row.get::<_, String>(0))
        .ok()
        .and_then(|json| serde_json::from_str(&json).ok())
        .map(normalize)
        .unwrap_or_else(|| normalize(FocusRules::default()))
}
pub fn store(db: &rusqlite::Connection, rules: &FocusRules) -> Result<(), String> {
    let json = serde_json::to_string(rules).map_err(|e| e.to_string())?;
    db.execute("INSERT INTO settings(key,value) VALUES('focus_rules',?1) ON CONFLICT(key) DO UPDATE SET value=excluded.value", [json])
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Re-reads rules and the active flag, and publishes the site list for the browser helper.
pub fn refresh(db: &rusqlite::Connection, items: &[Item]) {
    let rules = load(db);
    let on = focus_active(items);
    let was_on = ACTIVE.swap(on, Ordering::SeqCst);
    if let Ok(root) = crate::browser_protocol::root() {
        if let Some(folder) = root.parent() {
            let _ = std::fs::create_dir_all(folder);
            let _ = crate::browser_protocol::atomic(
                &folder.join("focus.json"),
                &serde_json::json!({"active": on, "until": focus_until(items), "sites": rules.sites,
                    "adult": rules.adult, "updatedAt": crate::browser_protocol::now()}),
            );
        }
    }
    if let Ok(mut cached) = RULES.lock() {
        *cached = rules;
    }
    // A blocked app already in front when focus starts goes down too, not only the next switch.
    if on && !was_on {
        crate::fullscreen::enforce_focus(unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() });
    }
}

/// Process image path of the window's owner, for matching against the rules.
pub fn window_exe(hwnd: windows::Win32::Foundation::HWND) -> Option<String> {
    use windows_sys::Win32::{
        Foundation::CloseHandle,
        System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION},
    };
    let mut pid = 0u32;
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return None;
        }
        let mut buffer = [0u16; 1024];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut len) != 0;
        CloseHandle(handle);
        ok.then(|| String::from_utf16_lossy(&buffer[..len as usize]))
    }
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct FocusApp {
    pub exe: String,
    pub name: String,
    pub hint: Option<&'static str>,
}
/// Apps that have a visible window right now, plus apps already in the rules, for the picker.
pub fn apps_on_screen(saved: &[String]) -> Vec<FocusApp> {
    use windows::Win32::{
        Foundation::{HWND, LPARAM},
        UI::WindowsAndMessaging::{EnumWindows, GetWindowTextLengthW, IsWindowVisible},
    };
    let mut found: Vec<String> = saved.to_vec();
    unsafe extern "system" fn each(hwnd: HWND, data: LPARAM) -> windows::core::BOOL {
        let found = &mut *(data.0 as *mut Vec<String>);
        if IsWindowVisible(hwnd).as_bool() && GetWindowTextLengthW(hwnd) > 0 {
            if let Some(path) = window_exe(hwnd) {
                let name = path.rsplit('\\').next().unwrap_or(&path).to_lowercase();
                if !found.contains(&name) {
                    found.push(name);
                }
            }
        }
        true.into()
    }
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut Vec<String> as isize));
    }
    let mut apps: Vec<FocusApp> = found
        .into_iter()
        .filter(|exe| !ALWAYS_ALLOWED.contains(&exe.as_str()))
        .map(|exe| FocusApp { name: display_name(&exe), hint: app_hint(&exe), exe })
        .collect();
    apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    apps
}
/// "epicgameslauncher.exe" -> "Epicgameslauncher": good enough to recognise, no icon parsing.
fn display_name(exe: &str) -> String {
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut chars = stem.chars();
    chars.next().map(|c| c.to_uppercase().collect::<String>() + chars.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Item;

    fn rules(mode: &str, apps: &[&str], sites: &[&str]) -> FocusRules {
        FocusRules {
            mode: mode.into(),
            apps: apps.iter().map(|a| a.to_string()).collect(),
            sites: sites.iter().map(|s| s.to_string()).collect(),
            adult: String::new(),
        }
    }

    #[test]
    fn apps_get_keep_or_close_hints() {
        assert_eq!(app_hint("C:\\Apps\\Discord.exe"), Some("distracting"));
        assert_eq!(app_hint("steam.exe"), Some("distracting"));
        assert_eq!(app_hint("Code.exe"), Some("work"));
        assert_eq!(app_hint("chrome.exe"), Some("work"));
        assert_eq!(app_hint("mystery.exe"), None);
    }

    #[test]
    fn adult_block_follows_its_setting() {
        let mut r = normalize(rules("block", &[], &[]));
        assert_eq!(r.adult, "off");
        assert!(!adult_blocked(&r, true));
        r.adult = "focus".into();
        assert!(adult_blocked(&r, true) && !adult_blocked(&r, false));
        r.adult = "always".into();
        assert!(adult_blocked(&r, false));
        r.adult = "sometimes".into();
        assert_eq!(normalize(r).adult, "off");
        assert!(crate::browser_protocol::ADULT_SITES.iter().chain(crate::browser_protocol::ADULT_TLDS.iter()).all(|d| !d.contains('/') && d.to_lowercase() == *d));
    }

    #[test]
    fn rules_are_cleaned_up() {
        let clean = normalize(rules("weird", &[" Discord.EXE ", "discord.exe", "notepad", ""], &["https://www.YouTube.com/watch?v=1", "x.com", "bad host!", "x.com"]));
        assert_eq!(clean.mode, "block");
        assert_eq!(clean.apps, vec!["discord.exe"]);
        assert_eq!(clean.sites, vec!["youtube.com", "x.com"]);
        assert_eq!(normalize(rules("allow", &[], &[])).mode, "allow");
    }

    #[test]
    fn block_mode_minimizes_listed_apps_only() {
        let r = rules("block", &["discord.exe"], &[]);
        assert!(should_minimize(&r, "C:\\Apps\\Discord.exe"));
        assert!(!should_minimize(&r, "C:\\Windows\\notepad.exe"));
    }

    #[test]
    fn allow_mode_minimizes_everything_else_but_never_buddy_or_windows() {
        let r = rules("allow", &["code.exe"], &[]);
        assert!(!should_minimize(&r, "C:\\VS Code\\Code.exe"));
        assert!(should_minimize(&r, "C:\\Steam\\steam.exe"));
        for safe in ["desktop-buddy.exe", "explorer.exe", "SearchHost.exe", "Taskmgr.exe", "msedgewebview2.exe"] {
            assert!(!should_minimize(&r, safe), "{safe} must never be minimized");
        }
    }

    #[test]
    fn only_a_running_focus_timer_turns_focus_on() {
        let timer = |state: &str, source: &str| Item { kind: "timer".into(), state: state.into(), source: source.into(), ..Default::default() };
        assert!(focus_active(&[timer("running", "focus")]));
        assert!(!focus_active(&[timer("paused", "focus")]));
        assert!(!focus_active(&[timer("running", "")]));
        assert!(!focus_active(&[]));
    }

    #[test]
    fn focus_ends_when_the_latest_focus_timer_is_due() {
        let timer = |state: &str, due: i64| Item { kind: "timer".into(), state: state.into(), source: "focus".into(), due_at: due, ..Default::default() };
        assert_eq!(focus_until(&[timer("running", 500), timer("running", 900), timer("paused", 5000)]), 900);
        assert_eq!(focus_until(&[]), 0);
    }
    #[test]
    fn quick_sets_add_apps_and_sites() {
        let (apps, sites) = quick_set("social").unwrap();
        assert!(apps.contains(&"discord.exe") && sites.contains(&"instagram.com"));
        assert!(quick_set("video").unwrap().1.contains(&"youtube.com"));
        assert!(quick_set("games").unwrap().0.contains(&"steam.exe"));
        assert!(quick_set("nope").is_none());
    }
}
