//! Native, idle-static Windows companion and temporary copy-only file handoff.
use super::*;
use crate::pet_art::{self, AnimationPhase, AnimationSet, Appearance, Cue, RigPose, Scene};
use std::{
    cell::RefCell,
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering},
    time::Instant,
};
use windows::{
    core::{implement, w, Ref, BOOL, HRESULT, PCWSTR},
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            Com::*, DataExchange::RegisterClipboardFormatW, LibraryLoader::GetModuleHandleW,
            Memory::*, Ole::*, SystemServices::*,
        },
        UI::{
            HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*,
        },
    },
};

const SHOW: u32 = WM_APP + 11;
const HIDE: u32 = WM_APP + 12;
const RESET: u32 = WM_APP + 13;
const HOLD: u32 = WM_APP + 14;
const COPY: u32 = WM_APP + 15;
const COMMANDS: u32 = WM_APP + 16;
const CLOSE_COMMANDS: u32 = WM_APP + 17;
const APPEARANCE: u32 = WM_APP + 18;
const PREVIEW: u32 = WM_APP + 19;
const REFRESH_INDICATORS: u32 = WM_APP + 20;
const PLAY_CUE: u32 = WM_APP + 21;
const HALO_REFRESH: u32 = WM_APP + 22;
const EXPLAINING: u32 = WM_APP + 23;
const THINKING: u32 = WM_APP + 24;
const WATCH_BUBBLE: u32 = WM_APP + 25;
const QUIET: u32 = WM_APP + 26;
const GREET: u32 = WM_APP + 27;
/// The name screen readers announce for the pet window.
pub const PET_TITLE: &str = "Kitty, your desktop buddy. Drop files on me to hold them.";
const FULLSCREEN: u32 = WM_APP + 28;
const PLAY_SCENE: u32 = WM_APP + 29;
/// Repaints the rigged pet while a scene plays (30 fps) or focus breathes (15 fps).
const ANIM_TIMER: usize = 6;
const THINKING_TIMER: usize = 5;
const MOTION_TIMER: usize = 2;
const COUNTDOWN_TIMER: usize = 3;
const NOTICE_TIMER: usize = 4;
/// The pets you can choose: Calico and the white Samoyed are the main pets. Other art stays in the code.
pub const APPEARANCES: [Appearance; 2] = [Appearance::Calico, Appearance::Samoyed];
const WIDTH: i32 = 128;
const HEIGHT: i32 = 136;
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    visible: bool,
    command_bar_visible: bool,
    count: usize,
    seconds_left: u64,
    message: String,
}
pub struct Control {
    hwnd: AtomicIsize,
    stopping: AtomicBool,
    status: Mutex<Status>,
    pending: Mutex<VecDeque<(u64, Result<Vec<PathBuf>, String>)>>,
    import_queue: Mutex<VecDeque<(u64, crate::drop_data::DropData)>>,
    quiet: AtomicBool,
    import_generation: AtomicU64,
    active_import: AtomicU64,
    importing: AtomicBool,
    copy_reply: Mutex<Option<std::sync::mpsc::SyncSender<Result<(), String>>>>,
}
impl Control {
    fn queue_import_result(&self, generation: u64, result: Result<Vec<PathBuf>, String>) -> bool {
        let Ok(mut pending) = self.pending.lock() else { return false; };
        if self.stopping.load(Ordering::Relaxed)
            || self.import_generation.load(Ordering::SeqCst) != generation {
            return false;
        }
        if pending.len() >= 20 { return false; }
        pending.push_back((generation, result));
        true
    }
}
struct State {
    app: tauri::AppHandle,
    control: Arc<Control>,
    files: Vec<PathBuf>,
    hold_generation: u64,
    cleared: Option<ClearedHold>,
    press: Option<(POINT, RECT, bool)>,
    hover: bool,
    explaining: bool,
    thinking: Option<Instant>,
    loading: bool,
    bubble_window: Option<HWND>,
    bubble_hook: Option<HHOOK>,
    appearance: Appearance,
    indicators: Indicators,
    motion_set: usize,
    motion: Option<(AnimationPhase, usize, bool)>,
    motion_deadline: Option<Instant>,
    drop_notice: Option<Instant>,
    scene: Option<(Scene, Instant)>,
    /// Petting detection: last cursor x, direction, back-and-forth turns, time of last turn.
    rub: (i32, i32, u8, Instant),
    /// Cursor over the head, -1 (left) to 1 (right).
    rub_at: f32,
}
/// What "Clear held references" removed, kept briefly so the clear can be undone.
struct ClearedHold {
    files: Vec<PathBuf>,
    refs: Vec<(PathBuf, crate::held_refs::Reference)>,
    at: Instant,
}
const UNDO_CLEAR: Duration = Duration::from_secs(30);
impl ClearedHold {
    fn fresh(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.at) <= UNDO_CLEAR
    }
}
thread_local! { static STATE: RefCell<Option<State>> = const { RefCell::new(None) }; }
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
fn with_state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}
pub(crate) unsafe fn held_paths() -> Vec<PathBuf> {
    if let Some(hwnd) = with_state(|state| HWND(state.control.hwnd.load(Ordering::Relaxed) as _)) { refresh_hold(hwnd); }
    with_state(|state| state.files.clone()).unwrap_or_default()
}
pub fn appearance() -> Appearance {
    with_state(|state| state.appearance).unwrap_or_default()
}
pub fn explanation_position(control: &Control) -> Option<(i32,i32,&'static str,i32)> {
    explanation_position_for_size(control, 420, 480)
}
pub fn explanation_position_for_size(control: &Control, width: i32, height: i32) -> Option<(i32,i32,&'static str,i32)> {
    unsafe {
        let hwnd=HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if hwnd.0.is_null() {return None;}
        let mut pet=RECT::default();GetWindowRect(hwnd,&mut pet).ok()?;
        let mut info=MONITORINFO{cbSize:std::mem::size_of::<MONITORINFO>() as u32,..Default::default()};
        if !GetMonitorInfoW(MonitorFromWindow(hwnd,MONITOR_DEFAULTTONEAREST),&mut info).as_bool(){return None;}
        let scale=GetDpiForWindow(hwnd).max(96) as i32;let width=width*scale/96;let height=height.max(1)*scale/96;let work=info.rcWork;
        let right=pet.right+width+12<=work.right;
        let x=if right {pet.right+4}else{pet.left-width+16};
        let y=(pet.top+50*scale/96-height/2).clamp(work.top,(work.bottom-height).max(work.top));
        let tail=((pet.top+50*scale/96-y)*100/height).clamp(10,90);
        Some((x.clamp(work.left,(work.right-width).max(work.left)),y,if right {"left"} else {"right"},tail))
    }
}

pub fn quiet(app:&tauri::AppHandle)->bool {
 if let Some(control)=app.try_state::<Arc<Control>>(){return control.quiet.load(Ordering::SeqCst);}
 setting(app,"quiet_mode").as_deref()==Some("true")
}
pub fn set_quiet(app:&tauri::AppHandle,enabled:bool){if let Some(control)=app.try_state::<Arc<Control>>(){control.quiet.store(enabled,Ordering::SeqCst);}post_pet_value(app,QUIET,enabled as usize);}
pub fn preview_held(path:PathBuf,generation:u64){
 let app=with_state(|state| (state.hold_generation==generation && state.files.contains(&path)).then(||state.app.clone())).flatten();
 if let Some(app)=app{crate::held_preview::open(app,path);}
}
pub fn thinking(app: &tauri::AppHandle, active: bool) { post_pet_value(app, THINKING, active as usize); }
pub fn watch_bubble(app: &tauri::AppHandle, window: isize) { post_pet_value(app, WATCH_BUBBLE, window as usize); }
fn post_pet_value(app: &tauri::AppHandle, message: u32, value: usize) {
    if let Some(control)=app.try_state::<Arc<Control>>() {
        let hwnd=HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if !hwnd.0.is_null() { unsafe {let _=PostMessageW(Some(hwnd),message,WPARAM(value),LPARAM(0));} }
    }
}
fn outside_bubble(point: POINT, rect: RECT) -> bool { point.x < rect.left || point.x >= rect.right || point.y < rect.top || point.y >= rect.bottom }
unsafe extern "system" fn bubble_mouse(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code>=0 && matches!(wp.0 as u32,WM_LBUTTONDOWN|WM_RBUTTONDOWN|WM_MBUTTONDOWN|WM_XBUTTONDOWN) {
        let point=(*(lp.0 as *const MSLLHOOKSTRUCT)).pt;
        STATE.with(|state| { if let Ok(state)=state.try_borrow() { if let Some(window)=state.as_ref().and_then(|state|state.bubble_window) {
            let mut rect=RECT::default();
            if IsWindowVisible(window).as_bool() && GetWindowRect(window,&mut rect).is_ok() && outside_bubble(point,rect) { if let Some(state)=state.as_ref(){crate::screen_helper::dismiss_presentation(&state.app);}
                let _=PostMessageW(Some(window),WM_CLOSE,WPARAM(0),LPARAM(0)); }
        } } });
    }
    // Never consume the click: it still reaches the application beneath it.
    CallNextHookEx(None,code,wp,lp)
}

pub fn explaining(app: &tauri::AppHandle, active: bool) {
    if let Some(control) = app.try_state::<Arc<Control>>() {
        let hwnd = HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if !hwnd.0.is_null() { unsafe { let _ = PostMessageW(Some(hwnd), EXPLAINING, WPARAM(active as usize), LPARAM(0)); } }
    }
}

pub fn set_appearance(app: &tauri::AppHandle, appearance: Appearance) {
    if let Some(control) = app.try_state::<Arc<Control>>() {
        let hwnd = HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if !hwnd.0.is_null() {
            if let Some(index) = APPEARANCES.iter().position(|candidate| *candidate == appearance) {
                let _ = unsafe { PostMessageW(Some(hwnd), APPEARANCE, WPARAM(index), LPARAM(0)) };
            }
        }
    }
}
pub fn reset(app: &tauri::AppHandle) -> Result<(), String> { message(app, RESET) }
pub fn preview(app: &tauri::AppHandle, index: usize) {
    if let Some(control) = app.try_state::<Arc<Control>>() {
        let hwnd = HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if !hwnd.0.is_null() && index < 5 {
            let _ = unsafe { PostMessageW(Some(hwnd), PREVIEW, WPARAM(index), LPARAM(0)) };
        }
    }
}

impl State {
    fn frames(&self, phase: AnimationPhase) -> &'static [pet_art::PoseKeyframe] {
        let set = &self.appearance.animation_sets()[self.motion_set];
        match phase {
            AnimationPhase::Pickup => set.pickup,
            AnimationPhase::Held => set.held,
            AnimationPhase::Release => set.release,
            AnimationPhase::Activity(cue) => cue.frames(),
        }
    }
}

unsafe fn advance_motion(hwnd: HWND, state: &mut State, next: Option<(AnimationPhase, usize, bool)>) {
    let _ = KillTimer(Some(hwnd), MOTION_TIMER);
    state.motion = None;
    state.motion_deadline = None;
    if let Some((phase, index, _)) = next.filter(|_| IsWindowVisible(hwnd).as_bool()) {
        let mut enabled = BOOL(1);
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION, 0, Some((&mut enabled as *mut BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        if enabled.as_bool() && !state.control.quiet.load(Ordering::SeqCst) {
            if let Some(frame) = state.frames(phase).get(index) {
                let delay = u32::from(frame.duration_ms).max(16);
                if SetTimer(Some(hwnd), MOTION_TIMER, delay, None) != 0 {
                    state.motion = next;
                    state.motion_deadline = Some(Instant::now() + Duration::from_millis(delay.into()));
                }
            }
        }
    }
    let _ = InvalidateRect(Some(hwnd), None, false);
}

fn can_play_cue(motion: Option<(AnimationPhase, usize, bool)>) -> bool {
    motion.is_none_or(|(phase, _, preview)| !preview && matches!(phase, AnimationPhase::Activity(_)))
}

/// Plays a short acted-out scene (petting, swat, eating) over whatever the pet is doing.
pub fn scene(app: &tauri::AppHandle, scene: Scene) {
    post_pet_value(app, PLAY_SCENE, scene as usize);
}

/// Scenes and focus breathing are motion: skipped in quiet mode or when Windows animations are off.
unsafe fn motion_allowed(state: &State) -> bool {
    let mut enabled = BOOL(1);
    let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&mut enabled as *mut BOOL).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    enabled.as_bool() && !state.control.quiet.load(Ordering::SeqCst)
}

/// Keeps the frame timer running only while something moves: a scene, or focus breathing.
unsafe fn schedule_frames(hwnd: HWND, state: &mut State) {
    if state.scene.is_some_and(|(scene, at)| at.elapsed().as_millis() as u64 >= scene.duration_ms()) {
        state.scene = None;
    }
    let moving = IsWindowVisible(hwnd).as_bool() && motion_allowed(state);
    let interval = match (moving, state.scene.is_some(), crate::focus::active()) {
        (false, _, _) => 0,
        (true, true, _) => 33,
        (true, false, true) => 66,
        _ => 0,
    };
    if interval == 0 {
        state.scene = None;
        let _ = KillTimer(Some(hwnd), ANIM_TIMER);
    } else {
        let _ = SetTimer(Some(hwnd), ANIM_TIMER, interval, None);
    }
}

/// Counts back-and-forth strokes over the head; three quick turns start (or keep up) petting.
fn rub(state: &mut State, x: i32, y: i32) -> bool {
    if !(14..72).contains(&y) || !(24..104).contains(&x) || state.press.is_some() {
        state.rub.2 = 0;
        return false;
    }
    state.rub_at = ((x - 64) as f32 / 30.0).clamp(-1.0, 1.0);
    let (last, dir, turns, at) = state.rub;
    let step = (x - last).signum();
    let mut turns = if at.elapsed() > Duration::from_millis(700) { 0 } else { turns };
    let mut at = at;
    if step != 0 && dir != 0 && step != dir && (x - last).abs() < 40 {
        turns = turns.saturating_add(1);
        at = Instant::now();
    }
    state.rub = (x, if step != 0 { step } else { dir }, turns, at);
    turns >= 3
}

pub fn cue(app: &tauri::AppHandle, cue: Cue) {
    if let Some(control) = app.try_state::<Arc<Control>>() {
        let hwnd = HWND(control.hwnd.load(Ordering::Relaxed) as _);
        if !hwnd.0.is_null() {
            let _ = unsafe { PostMessageW(Some(hwnd), PLAY_CUE, WPARAM(cue as usize), LPARAM(0)) };
        }
    }
}

fn seconds(deadline: Option<Instant>) -> u64 {
    deadline
        .map(|d| {
            d.saturating_duration_since(Instant::now())
                .as_millis()
                .div_ceil(1000) as u64
        })
        .unwrap_or(0)
}
fn publish(state: &State) {
    if let Ok(mut status) = state.control.status.lock() {
        status.count = state.files.len();
        status.seconds_left = 0;
    }
}
fn merge_files(existing:&[PathBuf],incoming:Vec<PathBuf>)->Result<Vec<PathBuf>,String>{
    let mut result=existing.to_vec();
    let key=|path:&Path| {if let Some(reference)=crate::held_refs::get(path){return format!("{}:{}",reference.link,reference.text);}std::fs::canonicalize(path).map(|path|path.to_string_lossy().into_owned()).unwrap_or_else(|_|path.to_string_lossy().to_lowercase())};
    let mut keys=existing.iter().map(|path|key(path)).collect::<std::collections::HashSet<_>>();
    for path in incoming {if keys.insert(key(&path)){result.push(path);}else if !existing.contains(&path){crate::held_refs::forget(&path);}}
    if result.len()>20 {return Err("Kitty can hold up to 20 references. Hand off or clear some first.".into());}
    Ok(result)
}
unsafe fn hold(hwnd: HWND, state: &mut State, files: Vec<PathBuf>) {
    state.cleared = None;
    state.drop_notice = None;
    let _ = KillTimer(Some(hwnd), NOTICE_TIMER);
    let added: Vec<String> = files.iter().map(|path| path.display().to_string()).collect();
    match merge_files(&state.files,files) {
        Ok(files)=>{state.files=files;crate::note_recent(&state.app,added);}
        Err(message)=>{if let Ok(mut status)=state.control.status.lock(){status.message=message;}state.drop_notice=Some(Instant::now()+Duration::from_secs(8));let _=SetTimer(Some(hwnd),NOTICE_TIMER,1000,None);return;}
    }
    state.hold_generation = state.hold_generation.wrapping_add(1);
    advance_motion(hwnd, state, Some((AnimationPhase::Pickup, 0, false)));
    if let Ok(mut status) = state.control.status.lock() {
        status.message =
            "References held until cleared or handed off. Click a card to preview, drag to paste, or use /copy.".into();
    }
    publish(state);
}
fn post_main(app: &tauri::AppHandle, quit: bool) {
    let h = app.clone();
    let _ = app.run_on_main_thread(move || {
        if quit {
            request_quit(&h)
        } else {
            show_panel(&h)
        }
    });
}
pub(crate) fn save(app: &tauri::AppHandle, key: &str, value: &str) {
    if let Some(core) = app.try_state::<Shared>() {
        if let Ok(db) = core.db.lock() {
            let _=db.execute("INSERT INTO settings(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]);
        }
    }
}
pub(crate) fn setting(app: &tauri::AppHandle, key: &str) -> Option<String> {
    let core = app.try_state::<Shared>()?;
    let db = core.db.lock().ok()?;
    db.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
        r.get(0)
    })
    .ok()
}
fn motion_setting(app: &tauri::AppHandle, appearance: Appearance) -> usize {
    setting(app, &format!("pet_motion_{}", appearance.key()))
        .and_then(|value| value.parse().ok())
        .filter(|index| *index < 5)
        .unwrap_or(0)
}
pub(crate) unsafe fn refresh_file_cards(hwnd: HWND) {
    if let Some((files, palette, generation)) = with_state(|s| (s.files.clone(), s.appearance.palette(), s.hold_generation)) {
        crate::file_halo::sync(hwnd, &files, palette, generation);
    }
}
unsafe fn refresh_hold(hwnd: HWND) {
    with_state(|s| publish(s));
    refresh_file_cards(hwnd);
    let _ = InvalidateRect(Some(hwnd), None, false);
}
fn format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
        ..Default::default()
    }
}
pub(super) fn validated(paths: Vec<PathBuf>) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() || paths.len() > 20 {
        return Err("Drop 1–20 local files or folders at a time.".into());
    }
    let mut total = 0;
    let mut out = Vec::new();
    for path in paths {
        // Incoming virtual files are materialized locally before reaching this check.
        let local = matches!(path.components().next(),Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
        total += path.as_os_str().len();
        if !local || !path.exists() || total > 65536 {
            return Err(
                "Only existing local file/folder paths are supported (64 KiB path limit).".into(),
            );
        }
        if !out.contains(&path) {
            out.push(path);
        }
    }
    Ok(out)
}
unsafe fn paths(data: &IDataObject) -> Result<Vec<PathBuf>, String> {
    let mut medium = data.GetData(&format()).map_err(err)?;
    let result = (|| {
        if medium.tymed != TYMED_HGLOBAL.0 as u32 {
            return Err("Unsupported file format.".into());
        }
        let drop = HDROP(medium.u.hGlobal.0);
        let count = DragQueryFileW(drop, u32::MAX, None);
        if count == 0 || count > 20 {
            return Err("Drop 1–20 local files or folders at a time.".into());
        }
        let mut out = Vec::new();
        for i in 0..count {
            let len = DragQueryFileW(drop, i, None);
            if len == 0 || len > 32767 {
                return Err("File path is too long.".into());
            }
            let mut buf = vec![0u16; len as usize + 1];
            if DragQueryFileW(drop, i, Some(&mut buf)) != len {
                return Err("Could not read the complete file path.".into());
            }
            use std::os::windows::ffi::OsStringExt;
            out.push(PathBuf::from(std::ffi::OsString::from_wide(
                &buf[..len as usize],
            )));
        }
        validated(out)
    })();
    ReleaseStgMedium(&mut medium);
    result
}
#[implement(IDropTarget)]
struct Target {
    hwnd: isize,
    supported: AtomicBool,
}
impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            let okay = data
                .as_ref()
                .is_some_and(|d| d.QueryGetData(&format()).is_ok() || crate::drop_data::supported(d))
                && incoming_effect(*effect) != DROPEFFECT_NONE;
            self.supported.store(okay, Ordering::Relaxed);
            *effect = if okay {
                incoming_effect(*effect)
            } else {
                DROPEFFECT_NONE
            };
            with_state(|s| s.hover = okay);
            let _ = InvalidateRect(Some(HWND(self.hwnd as _)), None, false);
            Ok(())
        }
    }
    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            *effect = if self.supported.load(Ordering::Relaxed)
                && incoming_effect(*effect) != DROPEFFECT_NONE
            {
                incoming_effect(*effect)
            } else {
                DROPEFFECT_NONE
            };
        }
        Ok(())
    }
    fn DragLeave(&self) -> windows::core::Result<()> {
        unsafe {
            with_state(|s| s.hover = false);
            let _ = InvalidateRect(Some(HWND(self.hwnd as _)), None, false);
        }
        Ok(())
    }
    fn Drop(
        &self,
        data: Ref<IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        _: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> windows::core::Result<()> {
        unsafe {
            let hwnd = HWND(self.hwnd as _);
            let accepted = incoming_effect(*effect);
            *effect = DROPEFFECT_NONE;
            let result = if accepted != DROPEFFECT_NONE {
                data.as_ref()
                    .ok_or("No file data.".into())
                    .and_then(|d| paths(d).map(crate::drop_data::DropData::Paths).or_else(|_| crate::drop_data::read(d)))
            } else {
                Err("The source did not allow copying or linking.".into())
            };
            let result = result.and_then(|data| match data {
                crate::drop_data::DropData::Paths(files) => validated(files).map(Some),
                data => start_import(data).map(|_| None),
            });
            with_state(|s| {
                s.hover = false;
                match result {
                    Ok(Some(files)) => {
                        hold(hwnd, s, files);
                        *effect = accepted;
                    }
                    Ok(None) => {
                        s.drop_notice = None;
                        let _ = KillTimer(Some(hwnd), NOTICE_TIMER);
                        *effect = accepted;
                    }
                    Err(message) => {
                        if let Ok(mut v) = s.control.status.lock() {
                            v.message = message;
                        }
                        s.drop_notice = Some(Instant::now() + Duration::from_secs(8));
                        let _ = SetTimer(Some(hwnd), NOTICE_TIMER, 1000, None);
                    }
                }
                publish(s);
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            Ok(())
        }
    }
}

fn incoming_effect(offered: DROPEFFECT) -> DROPEFFECT {
    if offered & DROPEFFECT_COPY != DROPEFFECT_NONE { DROPEFFECT_COPY }
    else if offered & DROPEFFECT_LINK != DROPEFFECT_NONE { DROPEFFECT_LINK }
    else { DROPEFFECT_NONE }
}

fn start_import(data: crate::drop_data::DropData) -> Result<(), String> {
    let (control, root) = with_state(|state| {
        let core = state.app.state::<Shared>();
        (state.control.clone(), core.data_path.join("drag-cache"))
    }).ok_or("Pet is unavailable.")?;
    let generation=control.import_generation.load(Ordering::SeqCst);
    let mut queue=control.import_queue.lock().map_err(err)?;
    if queue.len()>=4 {return Err("Four attachments are queued. Let them finish before adding more.".into());}
    queue.push_back((generation,data));
    if control.importing.swap(true,Ordering::SeqCst){return Ok(());}
    drop(queue);
    let import_control=control.clone();
    let worker=std::thread::Builder::new().name("buddy-file-import".into()).spawn(move||loop{
        let next={let mut queue=import_control.import_queue.lock().unwrap_or_else(|e|e.into_inner());
            match queue.pop_front(){Some(next)=>next,None=>{import_control.importing.store(false,Ordering::SeqCst);break;}}
        };
        let (generation,data)=next;
        if import_control.stopping.load(Ordering::SeqCst){break;}
        if import_control.import_generation.load(Ordering::SeqCst)!=generation {continue;}
        import_control.active_import.store(generation,Ordering::SeqCst);
        let result=crate::drop_data::materialize(data,&root).and_then(validated);
        if import_control.queue_import_result(generation,result){
            let hwnd=HWND(import_control.hwnd.load(Ordering::Relaxed) as _);
            unsafe{let _=PostMessageW(Some(hwnd),HOLD,WPARAM(0),LPARAM(0));}
        }
    });
    if worker.is_err(){control.import_queue.lock().map_err(err)?.clear();control.importing.store(false,Ordering::SeqCst);return Err("Could not start attachment import.".into());}
    Ok(())
}
#[implement(IDropSource)]
struct Source {
    control: Arc<Control>,
}
impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() || self.control.stopping.load(Ordering::Relaxed) {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }
    fn GiveFeedback(&self, _: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}
unsafe fn drag_out(hwnd: HWND) {
    refresh_hold(hwnd);
    // Clone before entering OLE's nested message loop; a newer hold never invalidates this transfer.
    let Some((files, control, deadline)) =
        with_state(|s| (s.files.clone(), s.control.clone(), s.hold_generation))
    else {
        return;
    };
    let result = (|| -> Result<bool, String> {
        let data = shell_data(files)?;
        let source: IDropSource = Source { control }.into();
        let mut effect = DROPEFFECT_NONE;
        let hr = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        if hr == DRAGDROP_S_CANCEL {
            return Ok(false);
        }
        hr.ok().map_err(err)?;
        Ok(hr == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY)
    })();
    with_state(|s| {
        if matches!(result, Ok(true)) {
            finish_handoff(hwnd, s, deadline);
        }
        if let Ok(mut v) = s.control.status.lock() {
            v.message = match result {
                Ok(true) => "Copy handoff accepted.".into(),
                Ok(false) => "Drag cancelled. Files remain held.".into(),
                Err(e) => e,
            };
        }
    });
    refresh_hold(hwnd);
}
unsafe fn finish_handoff(hwnd: HWND, state: &mut State, generation: u64) {
    // OLE can dispatch messages during a handoff. Preserve any newer batch.
    if state.hold_generation == generation {
        for path in &state.files {crate::held_refs::forget(path);}
        state.files.clear();
        state.hold_generation = state.hold_generation.wrapping_add(1);
        let _ = KillTimer(Some(hwnd), 1);
        advance_motion(hwnd, state, Some((AnimationPhase::Release, 0, false)));
        publish(state);
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}
fn remove_handed_off_file(
    files: &mut Vec<PathBuf>,
    current: u64,
    captured: u64,
    path: &Path,
) -> bool {
    if current != captured {
        return false;
    }
    let Some(index) = files.iter().position(|file| file == path) else {
        return false;
    };
    crate::held_refs::forget(&files[index]);
    files.remove(index);
    true
}
pub(crate) unsafe fn drag_held_file(hwnd: HWND, path: PathBuf, generation: u64) {
    let control = with_state(|s| {
        (s.hold_generation == generation && s.files.contains(&path)).then(|| s.control.clone())
    })
    .flatten();
    let Some(control) = control else {
        return;
    };
    let result = (|| -> Result<bool, String> {
        let data = shell_data(vec![path.clone()])?;
        let source: IDropSource = Source { control }.into();
        let mut effect = DROPEFFECT_NONE;
        let status = DoDragDrop(&data, &source, DROPEFFECT_COPY, &mut effect);
        if status == DRAGDROP_S_CANCEL {
            return Ok(false);
        }
        status.ok().map_err(err)?;
        Ok(status == DRAGDROP_S_DROP && effect == DROPEFFECT_COPY)
    })();
    with_state(|s| {
        if matches!(result, Ok(true))
            && remove_handed_off_file(&mut s.files, s.hold_generation, generation, &path)
        {
            if s.files.is_empty() {
                advance_motion(hwnd, s, Some((AnimationPhase::Release, 0, false)));
            }
            publish(s);
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        if let Ok(mut status) = s.control.status.lock() {
            status.message = match result {
                Ok(true) => "File handoff accepted. Other files remain held.".into(),
                Ok(false) => "Drag cancelled. The file remains held.".into(),
                Err(error) => error,
            };
        }
    });
}

unsafe fn shell_data(files: Vec<PathBuf>) -> Result<IDataObject, String> {
    let files = validated(files)?;
    let mut ids = Vec::new();
    for path in &files {
        use std::os::windows::ffi::OsStrExt;
        let text: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let id = ILCreateFromPathW(PCWSTR(text.as_ptr()));
        if id.is_null() {
            for p in ids {
                CoTaskMemFree(Some(p as _));
            }
            return Err("Windows could not prepare this file for transfer.".into());
        }
        ids.push(id);
    }
    let reference=files.iter().map(|path|crate::held_refs::get(path)).collect::<Option<Vec<_>>>().and_then(|references|{
        if references.is_empty(){None}else if references.len()==1{references.into_iter().next()}else{Some(crate::held_refs::Reference{text:references.iter().map(|reference|reference.text.as_str()).collect::<Vec<_>>().join("\r\n"),link:false,label:"Text references".into()})}
    });
    let raw: Vec<_> = ids.iter().map(|p| *p as *const _).collect();
    let array = SHCreateShellItemArrayFromIDLists(&raw);
    for id in ids {
        CoTaskMemFree(Some(id as _));
    }
    let data:IDataObject=array.map_err(err)?.BindToHandler(None::<&IBindCtx>, &BHID_DataObject).map_err(err)?;
    if let Some(reference)=reference {crate::held_refs::add_transfer_formats(&data,&reference)?;}
    Ok(data)
}
unsafe fn copy_held(hwnd: HWND) -> Result<(), String> {
    refresh_hold(hwnd);
    let (files, deadline) = with_state(|s| (s.files.clone(), s.hold_generation)).unwrap_or_default();
    let used: Vec<String> = files.iter().map(|path| path.display().to_string()).collect();
    let result = (|| -> Result<(), String> {
        let data = shell_data(files)?;
        prefer_copy(&data)?;
        OleSetClipboard(&data).map_err(err)?;
        OleFlushClipboard().map_err(err)?;
        Ok(())
    })();
    with_state(|s| {
        if result.is_ok() {
            finish_handoff(hwnd, s, deadline);
            crate::note_recent(&s.app, used);
        }
        if let Ok(mut status) = s.control.status.lock() {
            status.message=match &result{Ok(())=>"Copied file references. Paste in a folder or compatible app. Clipboard is now owned by your copy action.".into(),Err(e)=>e.clone()};
        }
    });
    result
}
unsafe fn prefer_copy(data: &IDataObject) -> Result<(), String> {
    let cf = RegisterClipboardFormatW(w!("Preferred DropEffect"));
    if cf == 0 {
        return Err("Windows could not register copy metadata.".into());
    }
    let global = GlobalAlloc(GMEM_MOVEABLE, 4).map_err(err)?;
    let ptr = GlobalLock(global);
    if ptr.is_null() {
        let _ = GlobalFree(Some(global));
        return Err("Could not allocate copy metadata.".into());
    }
    (ptr as *mut u32).write(DROPEFFECT_COPY.0);
    let _ = GlobalUnlock(global);
    let f = FORMATETC {
        cfFormat: cf as u16,
        ..format()
    };
    let medium = STGMEDIUM {
        tymed: TYMED_HGLOBAL.0 as u32,
        u: STGMEDIUM_0 { hGlobal: global },
        pUnkForRelease: std::mem::ManuallyDrop::new(None),
    };
    if let Err(e) = data.SetData(&f, &medium, true) {
        let _ = GlobalFree(Some(global));
        return Err(err(e));
    }
    Ok(())
}
unsafe fn clamp(hwnd: HWND, reset: bool) {
    let mut rect = RECT::default();
    let _ = GetWindowRect(hwnd, &mut rect);
    let point = if reset {
        POINT { x: 0, y: 0 }
    } else {
        POINT {
            x: rect.left,
            y: rect.top,
        }
    };
    let monitor = MonitorFromPoint(
        point,
        if reset {
            MONITOR_DEFAULTTOPRIMARY
        } else {
            MONITOR_DEFAULTTONEAREST
        },
    );
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if GetMonitorInfoW(monitor, &mut info).as_bool() {
        let r = info.rcWork;
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let x = if reset {
            r.right - width - 24
        } else {
            rect.left.clamp(r.left, (r.right - width).max(r.left))
        };
        let y = if reset {
            r.bottom - height - 24
        } else {
            rect.top.clamp(r.top, (r.bottom - height).max(r.top))
        };
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
}
unsafe fn persist_position(hwnd: HWND) {
    let mut r = RECT::default();
    if GetWindowRect(hwnd, &mut r).is_ok() {
        with_state(|s| save(&s.app, "pet_position", &format!("{},{}", r.left, r.top)));
    }
}
struct PetTimer {
    id: String,
    clock: TimerClock,
    /// Full length in seconds, so the fuse can show how much is left.
    total: u64,
}

enum TimerClock {
    Running(Instant),
    Paused(u64),
}

impl PetTimer {
    fn display(&self) -> Option<(u64, bool)> {
        match self.clock {
            TimerClock::Running(deadline) => {
                let left = seconds(Some(deadline));
                (left > 0).then_some((left, true))
            }
            TimerClock::Paused(left) => Some((left, false)),
        }
    }

    fn action(&self) -> &'static str {
        match self.clock {
            TimerClock::Running(_) => "pause",
            TimerClock::Paused(_) => "resume",
        }
    }
}

#[derive(Default)]
struct Indicators {
    timer: Option<PetTimer>,
    reminder: Option<ReminderMark>,
    todo_count: usize,
}

#[derive(Clone, Copy)]
enum ReminderMark {
    Scheduled,
    Due,
}

impl Indicators {
    fn visible_timer(&self) -> Option<&PetTimer> {
        self.timer.as_ref().filter(|timer| timer.display().is_some())
    }

    fn is_counting(&self) -> bool {
        self.visible_timer().is_some_and(|timer| timer.action() == "pause")
    }
}

fn read_indicators(app: &tauri::AppHandle) -> Indicators {
    let read = || -> Option<Indicators> {
        let core = app.try_state::<Shared>()?;
        let db = core.db.lock().ok()?;
        let mut query = db.prepare(
            "SELECT payload FROM items WHERE kind IN ('timer', 'reminder', 'attention', 'todo') ORDER BY created DESC",
        ).ok()?;
        let items = query.query_map([], |row| row.get::<_, String>(0)).ok()?;
        let mut indicators = Indicators::default();
        let mut paused = None;
        for item in items.filter_map(Result::ok).filter_map(|payload| serde_json::from_str::<Item>(&payload).ok()) {
            match item.kind.as_str() {
                "todo" if !item.done => indicators.todo_count += 1,
                "timer" if item.state == "running" && indicators.timer.is_none() => {
                    let left = remaining(&item, now(), ticks(), &core.run);
                    if left > 0 {
                        indicators.timer = Some(PetTimer {
                            total: timer_total(&item),
                            id: item.id,
                            clock: TimerClock::Running(Instant::now() + Duration::from_millis(left as u64)),
                        });
                    }
                }
                "timer" if item.state == "paused" && paused.is_none() => {
                    paused = Some(PetTimer {
                        total: timer_total(&item),
                        id: item.id,
                        clock: TimerClock::Paused((item.remaining_ms.max(0) as u64).div_ceil(1000)),
                    });
                }
                "reminder" if !item.done && indicators.reminder.is_none() => {
                    indicators.reminder = Some(ReminderMark::Scheduled);
                }
                "attention" if !item.done && item.source == "Reminder due" => {
                    indicators.reminder = Some(ReminderMark::Due);
                }
                _ => {}
            }
        }
        indicators.timer = indicators.timer.or(paused);
        Some(indicators)
    };
    read().unwrap_or_default()
}

unsafe fn update_countdown_tick(hwnd: HWND, indicators: &Indicators) {
    let _ = KillTimer(Some(hwnd), COUNTDOWN_TIMER);
    if IsWindowVisible(hwnd).as_bool() {
        let _ = SetTimer(Some(hwnd), COUNTDOWN_TIMER, if indicators.is_counting() { 1000 } else { 60_000 }, None);
    }
}

fn timer_total(item: &Item) -> u64 {
    (item.duration_ms.max(0) as u64).div_ceil(1000).max(1)
}

fn countdown_label(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}


const TODO_BOUNDS: RECT = RECT { left: 3, top: 3, right: 47, bottom: 31 };
const NOTICE_BOUNDS: RECT = RECT { left: 9, top: 91, right: 119, bottom: 109 };

unsafe fn show_todos(app: &tauri::AppHandle, _hwnd: HWND) {
    crate::bar::dismiss();
    crate::navigation::todo(app.clone(), appearance().palette());
}

unsafe fn show_drop_notice(hwnd: HWND, message: &str) {
    if let Ok(menu) = CreatePopupMenu() {
        let text = wide(message);
        let _ = AppendMenuW(menu, MF_STRING | MF_DISABLED, 0, PCWSTR(text.as_ptr()));
        let _ = AppendMenuW(menu, MF_STRING, 1, w!("Close"));
        let mut rect = RECT::default();
        let _ = GetWindowRect(hwnd, &mut rect);
        crate::bar::dismiss();
        let _ = crate::menu_theme::track(menu, hwnd, rect.left, rect.bottom, appearance().palette());
    }
}
unsafe fn badge(dc: HDC, mut rect: RECT, label: &str, surface: COLORREF, ink: COLORREF) {
    let fill = CreateSolidBrush(surface);
    let old_brush = SelectObject(dc, fill.into());
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let _ = RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, 8, 8);
    SelectObject(dc, old_pen);
    SelectObject(dc, old_brush);
    let _ = DeleteObject(fill.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, ink);
    let mut text = wide(label);
    let len = text.len() - 1;
    DrawTextW(dc, &mut text[..len], &mut rect, DT_CENTER | DT_SINGLELINE | DT_VCENTER);
}
/// Floor fuse: a surface plate under the pet whose top edge burns down as the timer runs.
/// The plate is needed because the window is colour-keyed black, so bare text would fringe.
/// A small twin-bell alarm clock at the pet's feet. Idle, its hands show the time of day; with a
/// timer, an accent wedge shows the time left and the number sits underneath in a bigger font.
const CLOCK_CENTER: (i32, i32) = (110, 102);
const CLOCK_R: i32 = 9;
/// Click and right-click area: the clock and the number under it.
const CLOCK_BOUNDS: RECT = RECT { left: 82, top: 88, right: 127, bottom: 135 };

/// End of a hand `len` long, `turn` of a full circle clockwise from 12 o'clock.
fn hand_end(center: (i32, i32), len: i32, turn: f32) -> (i32, i32) {
    let angle = turn * std::f32::consts::TAU;
    (center.0 + (len as f32 * angle.sin()).round() as i32, center.1 - (len as f32 * angle.cos()).round() as i32)
}
/// Share of the timer left, in 1% steps so the wedge only moves when it visibly would.
fn left_fraction(left: u64, total: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    (left.min(total) as f32 / total as f32 * 100.0).round() / 100.0
}
fn clock_menu_minutes(id: usize) -> Option<u32> {
    match id {
        101 => Some(5),
        102 => Some(15),
        103 => Some(25),
        104 => Some(50),
        _ => None,
    }
}
unsafe fn draw_clock(dc: HDC, timer: Option<(u64, u64, bool)>, minute_of_day: u32, palette: pet_art::Palette) {
    let (cx, cy) = CLOCK_CENTER;
    let r = CLOCK_R;
    let paused = matches!(timer, Some((_, _, false)));
    let brass = if paused { pet_art::rgb(143, 123, 109) } else { pet_art::rgb(201, 138, 60) };
    let face = if paused { pet_art::rgb(233, 225, 214) } else { pet_art::rgb(255, 246, 234) };
    let ink = pet_art::rgb(58, 38, 24);
    let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
    let blob = |l: i32, t: i32, rr: i32, b: i32, color: COLORREF| {
        let brush = CreateSolidBrush(color);
        let old = SelectObject(dc, brush.into());
        let _ = Ellipse(dc, l, t, rr, b);
        SelectObject(dc, old);
        let _ = DeleteObject(brush.into());
    };
    let line = |from: (i32, i32), to: (i32, i32), width: i32, color: COLORREF| {
        let pen = CreatePen(PS_SOLID, width, color);
        let old = SelectObject(dc, pen.into());
        let _ = MoveToEx(dc, from.0, from.1, None);
        let _ = LineTo(dc, to.0, to.1);
        SelectObject(dc, old);
        let _ = DeleteObject(pen.into());
    };
    // Bells, legs, body, face.
    blob(cx - r - 2, cy - r - 4, cx - r + 6, cy - r + 3, brass);
    blob(cx + r - 5, cy - r - 4, cx + r + 3, cy - r + 3, brass);
    line((cx - 5, cy + r - 2), (cx - 8, cy + r + 4), 2, brass);
    line((cx + 5, cy + r - 2), (cx + 8, cy + r + 4), 2, brass);
    blob(cx - r, cy - r, cx + r + 1, cy + r + 1, brass);
    let inner = r - 2;
    blob(cx - inner, cy - inner, cx + inner + 1, cy + inner + 1, face);
    match timer {
        None => {
            let minute = minute_of_day % 60;
            line((cx, cy), hand_end((cx, cy), 4, (minute_of_day % 720) as f32 / 720.0), 2, ink);
            line((cx, cy), hand_end((cx, cy), 6, minute as f32 / 60.0), 1, ink);
        }
        Some((left, total, running)) => {
            let share = left_fraction(left, total);
            let wedge = if running { palette.accent } else { pet_art::rgb(190, 176, 164) };
            let reach = inner - 1;
            if share >= 1.0 {
                blob(cx - reach, cy - reach, cx + reach + 1, cy + reach + 1, wedge);
            } else if share > 0.0 {
                // Pie runs counter-clockwise from its first radial, so starting at the hand and
                // ending at 12 fills exactly the clockwise share that is left.
                let (hx, hy) = hand_end((cx, cy), reach, share);
                let brush = CreateSolidBrush(wedge);
                let old = SelectObject(dc, brush.into());
                let _ = Pie(dc, cx - reach, cy - reach, cx + reach + 1, cy + reach + 1, hx, hy, cx, cy - reach);
                SelectObject(dc, old);
                let _ = DeleteObject(brush.into());
            }
            if running {
                line((cx, cy), hand_end((cx, cy), reach, share), 2, pet_art::rgb(192, 57, 43));
            } else {
                line((cx - 2, cy - 3), (cx - 2, cy + 3), 2, ink);
                line((cx + 2, cy - 3), (cx + 2, cy + 3), 2, ink);
            }
            // The number reads from across the desk: bigger and bolder than the old badge.
            let font = CreateFontW(-15, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, DEFAULT_PITCH.0 as u32, w!("Trebuchet MS"));
            let previous = SelectObject(dc, font.into());
            badge(dc, RECT { left: 82, top: 117, right: 127, bottom: 134 }, &countdown_label(left), palette.surface,
                if running { palette.accent } else { palette.ink });
            SelectObject(dc, previous);
            let _ = DeleteObject(font.into());
        }
    }
    blob(cx - 1, cy - 1, cx + 2, cy + 2, ink);
    SelectObject(dc, old_pen);
}
/// Right-click on the clock: preset lengths, a custom length in the bar, or stop.
unsafe fn clock_menu(hwnd: HWND, at: POINT) {
    let Some((app, current)) = with_state(|s| (s.app.clone(), s.indicators.timer.as_ref().map(|t| t.id.clone()))) else { return };
    let Ok(menu) = CreatePopupMenu() else { return };
    for (id, label) in [(101, w!("5 min")), (102, w!("15 min")), (103, w!("25 min")), (104, w!("50 min"))] {
        let _ = AppendMenuW(menu, MF_STRING, id, label);
    }
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let _ = AppendMenuW(menu, MF_STRING, 105, w!("Custom…"));
    if current.is_some() {
        let _ = AppendMenuW(menu, MF_STRING, 106, w!("Stop"));
    }
    let chosen = crate::menu_theme::track(menu, hwnd, at.x, at.y, appearance().palette()) as usize;
    let stop = |app: &tauri::AppHandle| {
        if let Some(id) = current.clone() {
            let _ = crate::remove_item(app.clone(), app.state::<Shared>(), id);
        }
    };
    if let Some(minutes) = clock_menu_minutes(chosen) {
        // One clock, one timer: a new length replaces the one that is running.
        stop(&app);
        let _ = crate::focus_minutes(&app, minutes);
    } else if chosen == 105 {
        crate::bar::open_with(&app, hwnd, "/t ");
    } else if chosen == 106 {
        stop(&app);
    }
}
fn change_pet_timer(app: tauri::AppHandle, (id, action): (String, &'static str)) {
    if let Some(core) = app.try_state::<Shared>() {
        let _ = timer_action(app.clone(), core, id, action.into());
    }
}
thread_local! { static FOCUS_CLOCK: Instant = Instant::now(); }
unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let dc = BeginPaint(hwnd, &mut ps);
    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
    SetMapMode(dc, MM_ANISOTROPIC);
    let _ = SetWindowExtEx(dc, 96, 96, None);
    let _ = SetViewportExtEx(dc, dpi, dpi, None);
    let bg = CreateSolidBrush(COLORREF(0));
    FillRect(
        dc,
        &RECT {
            left: 0,
            top: 0,
            right: WIDTH,
            bottom: HEIGHT,
        },
        bg,
    );
    let _ = DeleteObject(bg.into());
    let (count, hover, appearance, pose, file_motion, timer, paw, awake, cue, notice) = with_state(|state| {
        let count = state.files.len();
        let (pose, file_motion) = match state.motion {
            Some((phase, index, _)) => (
                state.frames(phase).get(index).copied()
                    .unwrap_or_else(|| AnimationSet::reduced_motion_pose(phase)),
                match phase {
                    AnimationPhase::Pickup => Some((0, 120_i32.saturating_sub(index.min(4) as i32 * 30))),
                    AnimationPhase::Release if index < 2 => Some((index as i32 * 180, -(index as i32) * 120)),
                    AnimationPhase::Held => Some((0, 0)),
                    _ => (count > 0).then_some((0, 0)),
                },
            ),
            None if count > 0 => (AnimationSet::reduced_motion_pose(AnimationPhase::Held), Some((0, 0))),
            None => (AnimationSet::neutral_still_pose(), None),
        };
        let cue = state.motion.and_then(|(phase, _, _)| match phase {
            AnimationPhase::Activity(cue) => Some(cue),
            _ => None,
        });
        let bar_open = state.control.status.lock().is_ok_and(|status| status.command_bar_visible);
        let timer = state.indicators.visible_timer().and_then(|timer| timer.display().map(|(left, running)|
            (left, running, timer.total, state.control.quiet.load(Ordering::SeqCst))));
        let awake = file_motion.is_some() || bar_open || timer.as_ref().is_some_and(|timer| timer.1)
            || cue.is_some_and(|cue| !matches!(cue, Cue::Settle | Cue::FocusPause | Cue::FileExpired));
        // The todo token is permanent fast access, so it is drawn even when the list is empty.
        let paw = (matches!(state.indicators.reminder, Some(ReminderMark::Due)), state.indicators.todo_count);
        let importing = state.control.importing.load(Ordering::SeqCst)
            && state.control.active_import.load(Ordering::SeqCst) == state.control.import_generation.load(Ordering::SeqCst);
        let notice = if importing { Some("Importing…") }
            else if state.drop_notice.is_some_and(|until| until > Instant::now()) { Some("Drop failed · click") }
            else { None };
        (count, state.hover, state.appearance, Some(pose), file_motion, timer, paw, awake, cue, notice)
    }).unwrap_or_default();
    let mapped = SaveDC(dc);
    SetMapMode(dc, MM_TEXT);
    let (thinking, nerdy)=with_state(|state| (state.thinking, state.explaining || state.loading)).unwrap_or_default();
    let mut pose=pose.unwrap_or_else(AnimationSet::neutral_still_pose);
    if let Some(started)=thinking {
        // A small glasses-and-head bob layers over the existing idle/held pose.
        let wave=(started.elapsed().as_secs_f32()*3.5).sin();
        pose.offset_y=pose.offset_y.saturating_add(if wave>0.45 {-1}else{0});
        pose.rotation_deg=pose.rotation_deg.saturating_add((wave*2.0) as i8);
    }
    let (scene, rig) = with_state(|state| {
        let scene = state.scene.map(|(scene, at)| (scene, (at.elapsed().as_millis() as f32 / scene.duration_ms() as f32).min(1.0)));
        let mut rig = scene.map_or_else(RigPose::default, |(scene, t)| pet_art::scene_pose(scene, t, state.rub_at));
        if crate::focus::active() {
            let calm = pet_art::focus_pose(FOCUS_CLOCK.with(|start| start.elapsed().as_secs_f32()));
            rig = if scene.is_some() {
                RigPose { band: true, clock: calm.clock, ..rig }
            } else if motion_allowed(state) {
                calm
            } else {
                RigPose { band: true, ..RigPose::default() }
            };
        }
        (scene, rig)
    }).unwrap_or_default();
    pet_art::draw_pose_rigged(dc, appearance, hover, dpi, pose, file_motion, awake || thinking.is_some(), cue, nerdy, &rig);
    if let Some((scene, t)) = scene {
        pet_art::draw_scene_marks(dc, dpi, scene, t);
    }
    let _ = RestoreDC(dc, mapped);
    let palette = appearance.palette();
    let font = if count > 0 || timer.is_some() || paw.1 > 0 || notice.is_some() {
        CreateFontW(-13, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, DEFAULT_PITCH.0 as u32, w!("Trebuchet MS"))
    } else {
        HFONT::default()
    };
    let previous_font = (!font.0.is_null()).then(|| SelectObject(dc, font.into()));
    let (due, pending) = paw;
    pet_art::draw_todo_icon(dc, appearance, due);
    if pending > 0 {
        let label = if pending > 9 { "9+".into() } else { pending.to_string() };
        badge(dc, RECT { left: 29, top: 3, right: 47, bottom: 20 }, &label, palette.surface, palette.ink);
    }
    if let Some(label) = notice {
        badge(dc, NOTICE_BOUNDS, label, palette.surface, palette.accent);
    }
    if let Some(word) = scene.and_then(|(scene, t)| pet_art::scene_word(scene, t)) {
        // A little plate above the head (bare text would fringe on the colour-keyed window).
        let width = 14 + 7 * word.chars().count() as i32;
        badge(dc, RECT { left: 70 - width / 2, top: 2, right: 70 + width / 2, bottom: 19 }, word, palette.surface, palette.accent);
    }
    if count > 0 {
        // The clock owns the bottom-right corner, so the held-files badge stops short of it.
        badge(dc, RECT { left: 9, top: 111, right: 78, bottom: 132 }, &format!("{count} held"), palette.surface, palette.ink);
    }
    draw_clock(dc, timer.map(|(left, running, total, _)| (left, total, running)),
        (crate::local_ms_of_day() / 60_000) as u32, palette);
    if let Some(previous_font) = previous_font {
        SelectObject(dc, previous_font);
        let _ = DeleteObject(font.into());
    }
    let _ = EndPaint(hwnd, &ps);
    refresh_file_cards(hwnd);
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(result) = crate::menu_theme::handle_message(msg, wp, lp) {
        return result;
    }
    match msg {
        WM_WINDOWPOSCHANGED | WM_SHOWWINDOW => {
            let result = DefWindowProcW(hwnd, msg, wp, lp);
            let _ = PostMessageW(Some(hwnd), HALO_REFRESH, WPARAM(0), LPARAM(0));
            result
        }
        WATCH_BUBBLE => {
            with_state(|state| {
                if let Some(hook)=state.bubble_hook.take() {let _=UnhookWindowsHookEx(hook);}
                state.bubble_window=(wp.0!=0).then_some(HWND(wp.0 as _));
                if state.bubble_window.is_some() {state.bubble_hook=SetWindowsHookExW(WH_MOUSE_LL,Some(bubble_mouse),GetModuleHandleW(None).ok().map(|module|HINSTANCE(module.0)),0).ok();}
            }); LRESULT(0)
        }
        QUIET => {
            with_state(|state|{state.control.quiet.store(wp.0!=0,Ordering::SeqCst);
                if wp.0!=0 {state.thinking=None;let _=KillTimer(Some(hwnd),THINKING_TIMER);advance_motion(hwnd,state,None);}
            });let _=InvalidateRect(Some(hwnd),None,false);LRESULT(0)
        }
        THINKING => {
            let _=KillTimer(Some(hwnd),THINKING_TIMER);
            with_state(|state| {
                state.thinking=None;
                state.loading=wp.0!=0;
                if wp.0!=0 {
                    state.explaining=true;
                    let mut enabled=BOOL(1);
                    let _=SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION,0,Some((&mut enabled as *mut BOOL).cast()),SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
                    if enabled.as_bool() && !state.control.quiet.load(Ordering::SeqCst) {state.thinking=Some(Instant::now());let _=SetTimer(Some(hwnd),THINKING_TIMER,120,None);}
                }
            });let _=InvalidateRect(Some(hwnd),None,false);LRESULT(0)
        }
        WM_TIMER if wp.0 == THINKING_TIMER => { let _=InvalidateRect(Some(hwnd),None,false);LRESULT(0) }
        EXPLAINING => { with_state(|state| state.explaining = wp.0 != 0); let _ = InvalidateRect(Some(hwnd), None, false); LRESULT(0) }
        HALO_REFRESH => { refresh_file_cards(hwnd); LRESULT(0) }
        WM_PAINT => {
            paint(hwnd);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        PLAY_CUE => {
            if let Some(&cue) = Cue::ALL.get(wp.0) {
                with_state(|state| {
                    if !state.control.quiet.load(Ordering::SeqCst) && can_play_cue(state.motion) {
                        advance_motion(hwnd, state, Some((AnimationPhase::Activity(cue), 0, false)));
                    } else {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                });
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == MOTION_TIMER => {
            with_state(|state| {
                if state.motion_deadline.is_none_or(|deadline| Instant::now() < deadline) {
                    return;
                }
                let next = state.motion.and_then(|(phase, index, preview)| {
                    if index.saturating_add(1) < state.frames(phase).len() {
                        return Some((phase, index + 1, preview));
                    }
                    match phase {
                        AnimationPhase::Pickup => Some((AnimationPhase::Held, 0, preview)),
                        AnimationPhase::Held if preview => Some((AnimationPhase::Release, 0, true)),
                        _ => None,
                    }
                });
                advance_motion(hwnd, state, next);
            });
            LRESULT(0)
        }
        PLAY_SCENE => {
            if let Some(&scene) = Scene::ALL.get(wp.0) {
                with_state(|state| {
                    if motion_allowed(state) {
                        state.scene = Some((scene, Instant::now()));
                    }
                    schedule_frames(hwnd, state);
                });
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_TIMER if wp.0 == ANIM_TIMER => {
            with_state(|state| schedule_frames(hwnd, state));
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == COUNTDOWN_TIMER => {
            with_state(|s| {
                update_countdown_tick(hwnd, &s.indicators);
                schedule_frames(hwnd, s);
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == 1 => {
            refresh_hold(hwnd);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == NOTICE_TIMER => {
            with_state(|state| {
                if state.drop_notice.is_none_or(|until| until <= Instant::now()) {
                    state.drop_notice = None;
                    let _ = KillTimer(Some(hwnd), NOTICE_TIMER);
                }
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        HOLD => {
            with_state(|s| {
                let pending = s.control.pending.lock().map(|mut p|p.drain(..).collect::<Vec<_>>()).unwrap_or_default();
                for (generation, result) in pending {
                    if generation != s.control.import_generation.load(Ordering::SeqCst) { continue; }
                    match result {
                        Ok(files) => hold(hwnd, s, files),
                        Err(message) => {
                            if let Ok(mut status) = s.control.status.lock() { status.message = message; }
                            s.drop_notice = Some(Instant::now() + Duration::from_secs(8));
                            let _ = SetTimer(Some(hwnd), NOTICE_TIMER, 1000, None);
                        }
                    }
                }
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            LRESULT(0)
        }
        COPY => {
            let result = copy_held(hwnd);
            with_state(|s| {
                if let Ok(mut reply) = s.control.copy_reply.lock() {
                    if let Some(tx) = reply.take() {
                        let _ = tx.send(result);
                    }
                }
            });
            LRESULT(0)
        }
        COMMANDS => {
            if let Some(app) = with_state(|s| s.app.clone()) {
                crate::bar::toggle(&app, hwnd);
            }
            LRESULT(0)
        }
        FULLSCREEN => {
            let user_visible = with_state(|s| s.control.status.lock().is_ok_and(|v| v.visible)).unwrap_or(false);
            let show = visible_after(user_visible, wp.0 != 0);
            let _ = ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
            with_state(|s| {
                update_countdown_tick(hwnd, &s.indicators);
                if !show {
                    advance_motion(hwnd, s, None);
                }
            });
            LRESULT(0)
        }
        GREET => {
            if let Some(app) = with_state(|s| s.app.clone()) {
                let today = crate::today();
                let asked = setting(&app, "focus_asked").as_deref() == Some(today.as_str());
                if IsWindowVisible(hwnd).as_bool()
                    && crate::bar::should_greet(crate::focus_pinned_today(&app), asked, quiet(&app))
                {
                    let first_run = setting(&app, "first_run_done").is_none();
                    save(&app, "focus_asked", &today);
                    save(&app, "first_run_done", "1");
                    crate::bar::greet(&app, hwnd, first_run);
                }
            }
            LRESULT(0)
        }
        CLOSE_COMMANDS => {
            crate::bar::dismiss();
            LRESULT(0)
        }
        APPEARANCE => {
            let appearance = APPEARANCES.get(wp.0).copied().unwrap_or_default();
            with_state(|state| {
                state.appearance = appearance;
                save(&state.app, "pet_appearance", appearance.key());
                let _ = state.app.emit("data-changed", ());
                state.motion_set = motion_setting(&state.app, appearance);
                advance_motion(hwnd, state, None);
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            crate::bar::repaint_theme();
            LRESULT(0)
        }
        PREVIEW => {
            with_state(|state| {
                if wp.0 < 5 && state.files.is_empty() {
                    state.motion_set = wp.0;
                    save(&state.app, &format!("pet_motion_{}", state.appearance.key()), &wp.0.to_string());
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = PostMessageW(Some(hwnd), SHOW, WPARAM(0), LPARAM(0));
                    advance_motion(hwnd, state, Some((AnimationPhase::Pickup, 0, true)));
                }
            });
            LRESULT(0)
        }
        REFRESH_INDICATORS => {
            with_state(|s| {
                s.indicators = read_indicators(&s.app);
                update_countdown_tick(hwnd, &s.indicators);
            });
            let _ = InvalidateRect(Some(hwnd), None, false);
            crate::bar::repaint_theme();
            LRESULT(0)
        }
        SHOW | HIDE => {
            let visible = msg == SHOW;
            let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
            if visible {
                clamp(hwnd, false);
            }
            with_state(|s| {
                update_countdown_tick(hwnd, &s.indicators);
                if !visible {
                    advance_motion(hwnd, s, None);
                }
                save(
                    &s.app,
                    "pet_visible",
                    if visible { "true" } else { "false" },
                );
                if let Ok(mut v) = s.control.status.lock() {
                    v.visible = visible;
                }
            });
            LRESULT(0)
        }
        RESET => {
            clamp(hwnd, true);
            persist_position(hwnd);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            clamp(hwnd, false);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            let _ = SetWindowPos(
                hwnd,
                None,
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            clamp(hwnd, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let mut p = POINT::default();
            let mut r = RECT::default();
            let _ = GetCursorPos(&mut p);
            let _ = GetWindowRect(hwnd, &mut r);
            with_state(|s| s.press = Some((p, r, false)));
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let (mx, my) = (lp.0 as i16 as i32 * 96 / dpi, (lp.0 >> 16) as i16 as i32 * 96 / dpi);
            with_state(|state| {
                if rub(state, mx, my) && motion_allowed(state) {
                    // While strokes continue, hold petting in its middle instead of restarting it.
                    let running = state.scene.is_some_and(|(scene, at)| scene == Scene::Pet && at.elapsed() < Duration::from_millis(1400));
                    let start = if running { Instant::now() - Duration::from_millis(600) } else { Instant::now() };
                    if !running || state.scene.is_some_and(|(_, at)| at.elapsed() > Duration::from_millis(600)) {
                        state.scene = Some((Scene::Pet, start));
                    }
                    schedule_frames(hwnd, state);
                }
            });
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let drag = with_state(|s| {
                if let Some((start, r, moved)) = s.press {
                    let dx = p.x - start.x;
                    let dy = p.y - start.y;
                    if moved || dx.abs() > 5 || dy.abs() > 5 {
                        if !s.files.is_empty() && GetAsyncKeyState(VK_MENU.0 as i32) >= 0 {
                            s.press = None;
                            return true;
                        }
                        s.press = Some((start, r, true));
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            r.left + dx,
                            r.top + dy,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
                false
            })
            .unwrap_or(false);
            if drag {
                let _ = ReleaseCapture();
                drag_out(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let press = with_state(|s| s.press.take()).flatten();
            let _ = ReleaseCapture();
            if let Some((_, _, moved)) = press {
                if moved {
                    crate::bar::dismiss();
                    clamp(hwnd, false);
                    persist_position(hwnd);
                } else {
                    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                    let x = lp.0 as i16 as i32 * 96 / dpi;
                    let y = (lp.0 >> 16) as i16 as i32 * 96 / dpi;
                    if let Some(Some(message)) = with_state(|s| {
                        let r = NOTICE_BOUNDS;
                        if s.drop_notice.is_some_and(|until| until > Instant::now())
                            && x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                            s.control.status.lock().ok().map(|status| status.message.clone())
                        } else { None }
                    }) {
                        show_drop_notice(hwnd, &message);
                        return LRESULT(0);
                    }
                    if let Some((app, timer, paw, clock)) = with_state(|s| {
                        let r = CLOCK_BOUNDS;
                        let hit = x >= r.left && x < r.right && y >= r.top && y < r.bottom;
                        let paw = TODO_BOUNDS;
                        let hits_paw = x >= paw.left && x < paw.right && y >= paw.top && y < paw.bottom;
                        (s.app.clone(), s.indicators.visible_timer().filter(|_| hit).map(|timer| (timer.id.clone(), timer.action())), hits_paw, hit)
                    }) {
                        if let Some(timer) = timer {
                            change_pet_timer(app, timer);
                        } else if clock {
                            let _ = crate::focus_minutes(&app, 25);
                        } else if paw {
                            show_todos(&app, hwnd);
                        } else {
                            crate::bar::answer(&app, hwnd);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state(|s| s.press = None);
            LRESULT(0)
        }
        WM_CONTEXTMENU => {
            refresh_hold(hwnd);
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let mut local = p;
            let _ = ScreenToClient(hwnd, &mut local);
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let (lx, ly) = (local.x * 96 / dpi, local.y * 96 / dpi);
            let c = CLOCK_BOUNDS;
            if lx >= c.left && lx < c.right && ly >= c.top && ly < c.bottom {
                clock_menu(hwnd, p);
                return LRESULT(0);
            }
            if let Ok(menu) = CreatePopupMenu() {
                let _ = AppendMenuW(menu, MF_STRING, 1, w!("Open tools"));
                let _ = AppendMenuW(menu, MF_STRING, 3, w!("Hide pet"));
                let _ = AppendMenuW(menu, MF_STRING, 2, w!("Clear held references"));
                if with_state(|s| s.cleared.as_ref().is_some_and(|c| c.fresh(Instant::now()))) == Some(true) {
                    let _ = AppendMenuW(menu, MF_STRING, 7, w!("Undo clear"));
                }
                let startup = if crate::autostart::enabled() { MF_CHECKED } else { MF_UNCHECKED };
                let _ = AppendMenuW(menu, MF_STRING | startup, 6, w!("Start with Windows"));
                let _ = AppendMenuW(menu, MF_STRING, 20, w!("Change pet…"));
                let _ = AppendMenuW(menu, MF_STRING, 5, w!("Quit"));
                let action = crate::menu_theme::track(menu, hwnd, p.x, p.y, appearance().palette());
                match action {
                    20 => {
                        // The search bar's pet list shows a live preview of each pet.
                        if let Some(app) = with_state(|s| s.app.clone()) {
                            crate::navigation::open(app, crate::commands::Destination::Settings);
                        }
                    }
                    1 => {
                        with_state(|s| post_main(&s.app, false));
                    }
                    2 => {
                        with_state(|s| {
                            s.control.import_generation.fetch_add(1, Ordering::SeqCst);
                            if let Ok(mut queue)=s.control.import_queue.lock(){queue.clear();}
                            if let Ok(mut pending)=s.control.pending.lock(){pending.clear();}
                            crate::held_preview::clear(&s.app);
                            s.cleared = (!s.files.is_empty()).then(|| ClearedHold {
                                refs: crate::held_refs::snapshot(&s.files),
                                files: s.files.clone(),
                                at: Instant::now(),
                            });
                            crate::held_refs::clear();
                            s.files.clear();
                            s.hold_generation = s.hold_generation.wrapping_add(1);
                            advance_motion(hwnd, s, None);
                            publish(s);
                        });
                        let _ = KillTimer(Some(hwnd), 1);
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    3 => {
                        let _ = PostMessageW(Some(hwnd), HIDE, WPARAM(0), LPARAM(0));
                    }
                    6 => {
                        if let Err(message) = crate::autostart::set(!crate::autostart::enabled()) {
                            with_state(|s| {
                                if let Ok(mut status) = s.control.status.lock() {
                                    status.message = message;
                                }
                                publish(s);
                            });
                        }
                    }
                    7 => {
                        with_state(|s| {
                            if let Some(cleared) = s.cleared.take().filter(|c| c.fresh(Instant::now())) {
                                crate::held_refs::restore(cleared.refs);
                                hold(hwnd, s, cleared.files);
                            }
                        });
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                    5 => {
                        with_state(|s| post_main(&s.app, true));
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize || wp.0 == VK_SPACE.0 as usize => {
            if let Some(app) = with_state(|s| s.app.clone()) {
                crate::bar::answer(&app, hwnd);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = RevokeDragDrop(hwnd);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            with_state(|state| {if let Some(hook)=state.bubble_hook.take(){let _=UnhookWindowsHookEx(hook);}});
            let _=KillTimer(Some(hwnd),THINKING_TIMER);
            crate::file_halo::clear();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
pub fn start(app: tauri::AppHandle, visible: bool) -> Result<Arc<Control>, String> {
    let control = Arc::new(Control {
        hwnd: AtomicIsize::new(0),
        stopping: AtomicBool::new(false),
        status: Mutex::new(Status::default()),
        pending: Mutex::new(VecDeque::new()),
            import_queue: Mutex::new(VecDeque::new()),
            quiet: AtomicBool::new(false),
        import_generation: AtomicU64::new(0),
        active_import: AtomicU64::new(0),
        importing: AtomicBool::new(false),
        copy_reply: Mutex::new(None),
    });
    let output = control.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || unsafe {
        if let Err(e) = OleInitialize(None) {
            let _ = tx.send(Err(e.to_string()));
            return;
        }
        let result = (|| -> windows::core::Result<HWND> {
            let instance = GetModuleHandleW(None)?;
            let class = w!("DesktopBuddyNativePet");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(proc),
                hInstance: instance.into(),
                lpszClassName: class,
                hCursor: LoadCursorW(None, IDC_HAND)?,
                ..Default::default()
            };
            if RegisterClassW(&wc) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            // A pet that is no longer offered falls back to the first main pet.
            let appearance = setting(&app, "pet_appearance")
                .as_deref()
                .map(Appearance::from_key)
                .filter(|pet| APPEARANCES.contains(pet))
                .unwrap_or(APPEARANCES[0]);
            output.quiet.store(setting(&app,"quiet_mode").as_deref()==Some("true"),Ordering::SeqCst);
            STATE.with(|s| {
                *s.borrow_mut() = Some(State {
                    indicators: read_indicators(&app),
                    app: app.clone(),
                    control: output.clone(),
                    files: vec![],
                    hold_generation: 0,
                    cleared: None,
                    press: None,
                    hover: false,
                    explaining: false,
                    thinking: None,
                    loading: false,
                    bubble_window: None,
                    bubble_hook: None,
                    appearance,
                    motion_set: motion_setting(&app, appearance),
                    motion: None,
                    motion_deadline: None,
                    drop_notice: None,
                    scene: None,
                    rub: (0, 0, 0, Instant::now()),
                    rub_at: 0.0,
                })
            });
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
                class,
                PCWSTR(wide(PET_TITLE).as_ptr()),
                WS_POPUP,
                0,
                0,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_COLORKEY)?;
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let _ = SetWindowPos(
                hwnd,
                None,
                0,
                0,
                WIDTH * dpi / 96,
                HEIGHT * dpi / 96,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
            if let Some(v) = setting(&app, "pet_position") {
                if let Some((x, y)) = v.split_once(',') {
                    if let (Ok(x), Ok(y)) = (x.parse::<i32>(), y.parse::<i32>()) {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            x,
                            y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            } else {
                clamp(hwnd, true);
            }
            clamp(hwnd, false);
            let target: IDropTarget = Target {
                hwnd: hwnd.0 as isize,
                supported: AtomicBool::new(false),
            }
            .into();
            RegisterDragDrop(hwnd, &target)?;
            let enabled = visible && setting(&app, "pet_visible").as_deref() != Some("false");
            let _ = ShowWindow(hwnd, if enabled { SW_SHOWNOACTIVATE } else { SW_HIDE });
            with_state(|s| update_countdown_tick(hwnd, &s.indicators));
            output.hwnd.store(hwnd.0 as isize, Ordering::Relaxed);
            output.status.lock().unwrap().visible = enabled;
            Ok(hwnd)
        })();
        match result {
            Ok(hwnd) => {
                if output.stopping.load(Ordering::Relaxed) || tx.send(Ok(())).is_err() {
                    let _ = RevokeDragDrop(hwnd);
                    let _ = DestroyWindow(hwnd);
                } else {
                    let mut msg = MSG::default();
                    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
            }
        }
        output.hwnd.store(0, Ordering::Relaxed);
        STATE.with(|s| *s.borrow_mut() = None);
        OleUninitialize();
    });
    match rx.recv_timeout(Duration::from_secs(8)) {
        Ok(result) => result?,
        Err(e) => {
            control.stopping.store(true, Ordering::Relaxed);
            unsafe {
                let hwnd = control.hwnd.load(Ordering::Relaxed);
                if hwnd != 0 {
                    let _ = PostMessageW(Some(HWND(hwnd as _)), WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            }
            return Err(e.to_string());
        }
    }
    Ok(control)
}
fn message(app: &tauri::AppHandle, msg: u32) -> Result<(), String> {
    let c = app
        .try_state::<Arc<Control>>()
        .ok_or("Pet is unavailable; use the tray tools.")?;
    let hwnd = c.hwnd.load(Ordering::Relaxed);
    if hwnd == 0 {
        return Err("Pet window is unavailable.".into());
    }
    unsafe { PostMessageW(Some(HWND(hwnd as _)), msg, WPARAM(0), LPARAM(0)).map_err(err) }
}
/// A fullscreen app hides the pet without changing the user's own show/hide choice.
fn visible_after(user_visible: bool, fullscreen: bool) -> bool {
    user_visible && !fullscreen
}
pub fn set_fullscreen(app: &tauri::AppHandle, on: bool) {
    post_pet_value(app, FULLSCREEN, on as usize);
}
/// Asks "What are we working on?" a few seconds after start, at most once a day.
pub fn greet_later(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(3));
        let _ = message(&app, GREET);
    });
}
pub fn refresh_indicators(app: &tauri::AppHandle) {
    let _ = message(app, REFRESH_INDICATORS);
}
#[tauri::command]
pub fn pet_show(app: tauri::AppHandle) -> Result<(), String> {
    message(&app, SHOW)
}
#[tauri::command]
pub fn pet_hide(app: tauri::AppHandle) -> Result<(), String> {
    message(&app, HIDE)
}
#[tauri::command]
pub fn pet_commands(app: tauri::AppHandle) -> Result<(), String> {
    message(&app, COMMANDS)
}
pub fn pet_menu(app: &tauri::AppHandle) -> Result<(), String> {
    message(app, WM_CONTEXTMENU)
}
pub fn close_commands(app: tauri::AppHandle) -> Result<(), String> {
    message(&app, CLOSE_COMMANDS)
}
pub fn bar_visibility(app: &tauri::AppHandle, visible: bool) {
    if let Some(c) = app.try_state::<Arc<Control>>() {
        let changed = c.status.lock().is_ok_and(|mut status| {
            let changed = status.command_bar_visible != visible;
            status.command_bar_visible = visible;
            changed
        });
        if changed {
            cue(app, if visible { Cue::Wake } else { Cue::Settle });
        }
    }
}
#[tauri::command]
pub fn pet_hold(app: tauri::AppHandle, paths: Vec<String>) -> Result<(), String> {
    let files = validated(paths.into_iter().map(PathBuf::from).collect())?;
    let c = app
        .try_state::<Arc<Control>>()
        .ok_or("Pet is unavailable")?;
    let mut pending = c.pending.lock().map_err(err)?;
    let generation = c.import_generation.load(Ordering::SeqCst);
    if pending.len()>=20 {return Err("Reference queue is full.".into());}
    pending.push_back((generation, Ok(files)));
    drop(pending);
    message(&app, HOLD)
}
#[tauri::command]
pub async fn pet_copy(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let c = app
            .try_state::<Arc<Control>>()
            .ok_or("Pet is unavailable")?;
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        {
            let mut reply = c.copy_reply.lock().map_err(err)?;
            if reply.is_some() {
                return Err("A copy action is already in progress.".into());
            }
            *reply = Some(tx);
        }
        if let Err(e) = message(&app, COPY) {
            *c.copy_reply.lock().map_err(err)? = None;
            return Err(e);
        }
        rx.recv_timeout(Duration::from_secs(5)).map_err(err)?
    })
    .await
    .map_err(err)?
}
#[tauri::command]
pub fn pet_status(app: tauri::AppHandle) -> Result<Status, String> {
    let c = app
        .try_state::<Arc<Control>>()
        .ok_or("Pet is unavailable")?;
    let result = c.status.lock().map_err(err)?.clone();
    Ok(result)
}
pub fn stop(app: &tauri::AppHandle) {
    if let Some(c) = app.try_state::<Arc<Control>>() {
        c.stopping.store(true, Ordering::Relaxed);
        unsafe {
            let _ = PostMessageW(
                Some(HWND(c.hwnd.load(Ordering::Relaxed) as _)),
                WM_CLOSE,
                WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]fn real_file_case_aliases_are_one_reference(){
        let root=std::env::temp_dir().join(format!("buddy-merge-{}",new_id()));std::fs::create_dir(&root).unwrap();let file=root.join("OriginalCase.txt");std::fs::write(&file,"fixture").unwrap();
        let merged=merge_files(&[file.clone()],vec![root.join("ORIGINALCASE.TXT")]).unwrap();assert_eq!(merged.len(),1);std::fs::remove_file(file).unwrap();std::fs::remove_dir(root).unwrap();
    }
    #[test]fn successive_drops_merge_deduplicate_and_respect_total_limit(){
        let first=vec![PathBuf::from("C:/example/a.txt")];
        let second=merge_files(&first,vec![PathBuf::from("c:/EXAMPLE/A.TXT"),PathBuf::from("C:/example/b.pdf")]).unwrap();
        assert_eq!(second.len(),2);assert_eq!(second[0],first[0]);
        let third=merge_files(&second,vec![PathBuf::from("C:/other/a.txt")]).unwrap();assert_eq!(third.len(),3);
        let full=(0..20).map(|i|PathBuf::from(format!("C:/item-{i}"))).collect::<Vec<_>>();assert!(merge_files(&full,vec![PathBuf::from("C:/extra")]).is_err());assert_eq!(full.len(),20);
    }
    #[test] fn bubble_outside_click_edges_do_not_swallow_inside_clicks() {
        let rect=RECT{left:100,top:100,right:400,bottom:300};
        assert!(!outside_bubble(POINT{x:100,y:100},rect));assert!(!outside_bubble(POINT{x:399,y:299},rect));
        assert!(outside_bubble(POINT{x:400,y:150},rect));assert!(outside_bubble(POINT{x:99,y:150},rect));
    }
    #[test]
    fn import_results_queue_and_clear_invalidates_earlier_callbacks() {
        let control = Control {
            hwnd: AtomicIsize::new(0),
            stopping: AtomicBool::new(false),
            status: Mutex::new(Status::default()),
            pending: Mutex::new(VecDeque::new()),
            import_queue: Mutex::new(VecDeque::new()),
            quiet: AtomicBool::new(false),
            import_generation: AtomicU64::new(1),
            active_import: AtomicU64::new(0),
            importing: AtomicBool::new(false),
            copy_reply: Mutex::new(None),
        };
        control.import_generation.store(2, Ordering::SeqCst);
        assert!(control.queue_import_result(2, Ok(vec![PathBuf::from("latest")])));
        assert!(control.queue_import_result(2,Ok(vec![PathBuf::from("next")])));
        assert!(!control.queue_import_result(1, Ok(vec![PathBuf::from("old")])));
        let (_, result) = control.pending.lock().unwrap().pop_front().unwrap();
        assert_eq!(result.unwrap(), vec![PathBuf::from("latest")]);
        let (_,result)=control.pending.lock().unwrap().pop_front().unwrap();assert_eq!(result.unwrap(),vec![PathBuf::from("next")]);
        control.import_generation.store(3, Ordering::SeqCst);
        assert!(!control.queue_import_result(2, Err("late error".into())));
        assert!(control.pending.lock().unwrap().is_empty());
        assert_eq!(incoming_effect(DROPEFFECT_COPY | DROPEFFECT_MOVE), DROPEFFECT_COPY);
        assert_eq!(incoming_effect(DROPEFFECT_LINK), DROPEFFECT_LINK);
        assert_eq!(incoming_effect(DROPEFFECT_MOVE), DROPEFFECT_NONE);
    }

    #[test]
    fn imported_attachments_roundtrip_through_the_existing_copy_handoff() {
        unsafe {
            OleInitialize(None).unwrap();
            let root = std::env::temp_dir().join(format!("buddy-import-copy-{}", super::super::new_id()));
            let files = crate::drop_data::materialize(crate::drop_data::DropData::Files(vec![
                ("猫.txt".into(), b"attachment one".to_vec()),
                ("menu.pdf".into(), b"attachment two".to_vec()),
            ]), &root).unwrap();
            let data = shell_data(files.clone()).unwrap();
            prefer_copy(&data).unwrap();
            assert_eq!(paths(&data).unwrap(), files);
            assert_eq!(std::fs::read(&files[0]).unwrap(), b"attachment one");
            assert_eq!(std::fs::read(&files[1]).unwrap(), b"attachment two");
            drop(data);
            std::fs::remove_dir_all(root).unwrap();
            OleUninitialize();
        }
    }
    #[test]
    fn task_reactions_cannot_interrupt_file_motion_or_preview() {
        assert!(can_play_cue(None));
        assert!(can_play_cue(Some((AnimationPhase::Activity(Cue::Wake), 0, false))));
        for phase in [AnimationPhase::Pickup, AnimationPhase::Held, AnimationPhase::Release] {
            assert!(!can_play_cue(Some((phase, 0, false))));
            assert!(!can_play_cue(Some((phase, 0, true))));
        }
        assert_eq!(Appearance::from_key("cat"), Appearance::Calico);
        assert_eq!(Appearance::from_key("husky"), Appearance::Calico);
        for (index, cue) in Cue::ALL.into_iter().enumerate() {
            assert_eq!(cue as usize, index);
            assert!(!cue.frames().is_empty());
            assert!(cue.frames().iter().map(|frame| u32::from(frame.duration_ms)).sum::<u32>() <= 350);
        }
    }

    use super::*;
    #[test]
    fn individual_handoff_removes_only_its_file_and_never_consumes_a_newer_hold() {
        let original=vec![PathBuf::from("a.txt"),PathBuf::from("b.pdf"),PathBuf::from("c.xlsx")];
        let mut files=original.clone();
        assert!(!remove_handed_off_file(&mut files,8,7,Path::new("b.pdf")));
        assert_eq!(files,original);
        assert!(remove_handed_off_file(&mut files,8,8,Path::new("b.pdf")));
        assert_eq!(files,vec![PathBuf::from("a.txt"),PathBuf::from("c.xlsx")]);
        assert!(!remove_handed_off_file(&mut files,8,8,Path::new("b.pdf")));
    }
    #[test]
    fn clock_hands_point_from_twelve_clockwise() {
        assert_eq!(hand_end((100, 100), 10, 0.0), (100, 90));
        assert_eq!(hand_end((100, 100), 10, 0.25), (110, 100));
        assert_eq!(hand_end((100, 100), 10, 0.5), (100, 110));
        assert_eq!(left_fraction(930, 1500), 0.62);
        assert_eq!(left_fraction(5, 0), 0.0);
        assert_eq!(left_fraction(2000, 1500), 1.0);
    }
    #[test]
    fn clock_sits_clear_of_the_todo_token_and_inside_the_window() {
        let c = CLOCK_BOUNDS;
        assert!(c.left >= TODO_BOUNDS.right || c.top >= TODO_BOUNDS.bottom);
        assert!(c.right <= WIDTH && c.bottom <= HEIGHT);
        assert!(CLOCK_R <= 10, "the clock stays small");
    }
    #[test]
    fn clock_menu_ids_map_to_minutes() {
        assert_eq!(clock_menu_minutes(101), Some(5));
        assert_eq!(clock_menu_minutes(104), Some(50));
        assert_eq!(clock_menu_minutes(105), None);
    }
    #[test]
    fn fullscreen_never_overrides_a_user_hide() {
        assert!(visible_after(true, false));
        assert!(!visible_after(true, true));
        assert!(!visible_after(false, false));
        assert!(!visible_after(false, true));
    }
    #[test]
    fn render_species_todo_badges_and_idle_held_poses_offscreen() {
        unsafe {
            let (width, height) = (880, 3610);
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: 40,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            let background = CreateSolidBrush(pet_art::rgb(29, 32, 34));
            FillRect(
                dc,
                &RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                },
                background,
            );
            let _ = DeleteObject(background.into());
            for (index, appearance) in APPEARANCES
                .into_iter()
                .enumerate()
            {
                for row in 0..3 {
                    let saved = SaveDC(dc);
                    let _ = SetViewportOrgEx(dc, 12 + (index % 3) as i32 * 290, 12 + ((index / 3) as i32 * 3 + row) * 300, None);
                    let held = row == 1;
                    let pose = if held {
                        AnimationSet::reduced_motion_pose(AnimationPhase::Held)
                    } else {
                        AnimationSet::neutral_still_pose()
                    };
                    pet_art::draw_pose_accessory(
                        dc,
                        appearance,
                        false,
                        192,
                        pose,
                        held.then_some((0, 0)),
                        held || row == 2,
                        None,
                        row == 2,
                    );
                    SetMapMode(dc, MM_ANISOTROPIC);
                    let _ = SetWindowExtEx(dc, 96, 96, None);
                    let _ = SetViewportExtEx(dc, 192, 192, None);
                    pet_art::draw_todo_icon(dc, appearance, held);
                    let font = CreateFontW(-13, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS,
                        CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, DEFAULT_PITCH.0 as u32, w!("Trebuchet MS"));
                    let previous = SelectObject(dc, font.into());
                    match row {
                        0 => draw_clock(dc, Some((930, 1500, true)), 600, appearance.palette()),
                        1 => draw_clock(dc, Some((312, 600, false)), 600, appearance.palette()),
                        _ => draw_clock(dc, None, 10 * 60 + 10, appearance.palette()),
                    }
                    SelectObject(dc, previous);
                    let _ = DeleteObject(font.into());
                    let _ = RestoreDC(dc, saved);
                }
            }
            let pixels = std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize);
            assert!(
                pixels
                    .chunks_exact(4)
                    .filter(|p| p[0] > 100 && p[1] > 100 && p[2] > 100)
                    .count()
                    > 3000
            );
            if let Some(path) = std::env::var_os("BUDDY_PET_THEME_PREVIEW") {
                let rgb: Vec<_> = pixels
                    .chunks_exact(4)
                    .flat_map(|p| [p[2], p[1], p[0]])
                    .collect();
                let mut out = Vec::new();
                {
                    let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
                    encoder.set_color(png::ColorType::Rgb);
                    encoder.set_depth(png::BitDepth::Eight);
                    encoder
                        .write_header()
                        .unwrap()
                        .write_image_data(&rgb)
                        .unwrap();
                }
                std::fs::write(path, out).unwrap();
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
    }
    #[test]
    fn render_rigged_scenes_offscreen() {
        // Rows: petting, swat, eating, focus for each pet; columns: moments through the scene.
        const MOMENTS: [f32; 6] = [0.05, 0.3, 0.43, 0.6, 0.8, 0.95];
        unsafe {
            let cell = 2 * WIDTH + 16;
            let (width, height) = (cell * MOMENTS.len() as i32, (2 * HEIGHT + 16) * 8);
            let dc = CreateCompatibleDC(None);
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: 40, biWidth: width, biHeight: -height, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0).unwrap();
            let old = SelectObject(dc, bitmap.into());
            let mut row = 0;
            for appearance in APPEARANCES {
                for scene in [Some(Scene::Pet), Some(Scene::Swat), Some(Scene::Eat), None] {
                    for (column, &t) in MOMENTS.iter().enumerate() {
                        let saved = SaveDC(dc);
                        let _ = SetViewportOrgEx(dc, column as i32 * cell + 8, row * (2 * HEIGHT + 16) + 8, None);
                        let rig = match scene {
                            Some(scene) => pet_art::scene_pose(scene, t, if column % 2 == 0 { -1.0 } else { 1.0 }),
                            None => pet_art::focus_pose(t * 3.0),
                        };
                        pet_art::draw_pose_rigged(dc, appearance, false, 192, AnimationSet::neutral_still_pose(), None, true, None, false, &rig);
                        if let Some(scene) = scene {
                            pet_art::draw_scene_marks(dc, 192, scene, t);
                        }
                        let _ = RestoreDC(dc, saved);
                    }
                    row += 1;
                }
            }
            let pixels = std::slice::from_raw_parts(bits as *const u8, (width * height * 4) as usize);
            assert!(pixels.chunks_exact(4).filter(|p| p[0] > 100 && p[1] > 100 && p[2] > 100).count() > 20_000);
            if let Some(path) = std::env::var_os("BUDDY_RIG_PREVIEW") {
                let rgb: Vec<_> = pixels.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
                let mut out = Vec::new();
                {
                    let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
                    encoder.set_color(png::ColorType::Rgb);
                    encoder.set_depth(png::BitDepth::Eight);
                    encoder.write_header().unwrap().write_image_data(&rgb).unwrap();
                }
                std::fs::write(path, out).unwrap();
            }
            SelectObject(dc, old);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(dc);
        }
    }
    #[test]
    fn shell_file_data_roundtrips_multiple_unicode_paths_without_touching_originals() {
        unsafe {
            OleInitialize(None).unwrap();
            let root = std::env::temp_dir().join(format!("buddy-shell-{}", super::super::new_id()));
            std::fs::create_dir_all(&root).unwrap();
            let files = vec![root.join("handoff.txt"), root.join("猫.txt")];
            for p in &files {
                std::fs::write(p, b"unchanged source").unwrap();
            }
            let data = shell_data(files.clone()).unwrap();
            prefer_copy(&data).unwrap();
            let f = FORMATETC {
                cfFormat: RegisterClipboardFormatW(w!("Preferred DropEffect")) as u16,
                ..format()
            };
            let mut medium = data.GetData(&f).unwrap();
            let ptr = GlobalLock(medium.u.hGlobal);
            assert!(!ptr.is_null());
            assert_eq!((ptr as *const u32).read(), DROPEFFECT_COPY.0);
            let _ = GlobalUnlock(medium.u.hGlobal);
            ReleaseStgMedium(&mut medium);
            assert_eq!(paths(&data).unwrap(), files);
            for p in &files {
                assert_eq!(std::fs::read(p).unwrap(), b"unchanged source");
            }
            drop(data);
            std::fs::remove_dir_all(root).unwrap();
            OleUninitialize();
        }
    }
    #[test]
    fn unsupported_file_batches_and_expired_deadlines_are_rejected() {
        assert!(validated(vec![]).is_err());
        assert!(validated(vec![PathBuf::from("relative.txt")]).is_err());
        assert!(validated(vec![PathBuf::from("C:/missing"); 21]).is_err());
        assert_eq!(seconds(Some(Instant::now() - Duration::from_secs(1))), 0);
        assert_eq!(seconds(None), 0);
    }
    #[test]
    fn native_drag_source_cancels_on_escape_or_shutdown_and_drops_only_after_release() {
        unsafe {
            let control = Arc::new(Control {
                hwnd: AtomicIsize::new(0),
                stopping: AtomicBool::new(false),
                status: Mutex::new(Status::default()),
                pending: Mutex::new(VecDeque::new()),
            import_queue: Mutex::new(VecDeque::new()),
            quiet: AtomicBool::new(false),
                import_generation: AtomicU64::new(0),
                active_import: AtomicU64::new(0),
                importing: AtomicBool::new(false),
                copy_reply: Mutex::new(None),
            });
            let source: IDropSource = Source {
                control: control.clone(),
            }
            .into();
            assert_eq!(
                source.QueryContinueDrag(true, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
            assert_eq!(
                source.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)),
                DRAGDROP_S_DROP
            );
            assert_eq!(source.QueryContinueDrag(false, MK_LBUTTON), HRESULT(0));
            control.stopping.store(true, Ordering::Relaxed);
            assert_eq!(
                source.QueryContinueDrag(false, MK_LBUTTON),
                DRAGDROP_S_CANCEL
            );
        }
    }
}
