use serde_json::Value;
use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};
pub const LIMIT: u64 = 512 * 1024;
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
pub fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}
pub fn root() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|path| PathBuf::from(path).join("local.dharu.desktopbuddy/browser-fill"))
        .ok_or("Local application data is unavailable.".into())
}
pub fn read(path: &Path) -> Result<Value, String> {
    let file = std::fs::File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("Browser message exceeded its size limit.".into());
    }
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}
pub fn atomic(path: &Path, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("Browser message exceeded its size limit.".into());
    }
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::File::create(&temporary).map_err(|error| error.to_string())?;
    file.write_all(&bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, path).map_err(|error| error.to_string())
}
pub fn read_frame(input: &mut impl Read) -> Result<Value, String> {
    let mut length = [0u8; 4];
    input
        .read_exact(&mut length)
        .map_err(|error| error.to_string())?;
    let length = u32::from_le_bytes(length) as u64;
    if length == 0 || length > LIMIT {
        return Err("Invalid native message length.".into());
    }
    let mut bytes = vec![0; length as usize];
    input
        .read_exact(&mut bytes)
        .map_err(|error| error.to_string())?;
    serde_json::from_slice(&bytes).map_err(|error| error.to_string())
}
pub fn write_frame(output: &mut impl Write, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    if bytes.len() as u64 > LIMIT {
        return Err("Native response too large.".into());
    }
    output
        .write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| output.write_all(&bytes))
        .and_then(|_| output.flush())
        .map_err(|error| error.to_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_frames_are_bounded_and_never_accept_paths_as_ids() {
        let value = serde_json::json!({"question":"Café 猫"});
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &value).unwrap();
        assert_eq!(read_frame(&mut &bytes[..]).unwrap(), value);
        assert!(read_frame(&mut &(LIMIT as u32 + 1).to_le_bytes()[..]).is_err());
        assert!(read_frame(&mut &bytes[..6]).is_err());
        for value in ["../file", "", "C:\\test", "a/b"] {
            assert!(!identifier(value));
        }
    }
}

/// Where Buddy publishes focus rules for the browser helper (next to the browser-fill folder).
pub fn focus_file() -> Result<PathBuf, String> {
    Ok(root()?.parent().ok_or("No data folder.")?.join("focus.json"))
}
/// Common adult sites, matched with their subdomains. Not exhaustive: the adult top-level
/// domains below and SafeSearch catch much of the rest.
pub const ADULT_SITES: [&str; 32] = [
    "pornhub.com", "xvideos.com", "xnxx.com", "xhamster.com", "redtube.com", "youporn.com",
    "onlyfans.com", "chaturbate.com", "stripchat.com", "spankbang.com", "brazzers.com", "tube8.com",
    "beeg.com", "eporner.com", "txxx.com", "hqporner.com", "porn.com", "livejasmin.com",
    "bongacams.com", "cam4.com", "motherless.com", "youjizz.com", "4tube.com", "porntrex.com",
    "thumbzilla.com", "fapello.com", "rule34.xxx", "nhentai.net", "e-hentai.org", "camsoda.com",
    "myfreecams.com", "fansly.com",
];
/// Top-level domains reserved for adult content; blocking "xxx" blocks every *.xxx site.
pub const ADULT_TLDS: [&str; 5] = ["xxx", "porn", "adult", "sex", "sexy"];

/// The helper's answer to the extension: sites to block, only while focus is on and not yet due,
/// and the 18+ list (with SafeSearch) when that is on, always or during focus.
#[allow(dead_code)] // used by the browser helper binary and tests, not the app
pub fn focus_reply(file: &Path, now: u64) -> Value {
    let saved = read(file).unwrap_or(Value::Null);
    let until = saved["until"].as_u64().unwrap_or(0);
    let active = saved["active"].as_bool() == Some(true) && until > now;
    let sites = if active { saved["sites"].clone() } else { serde_json::json!([]) };
    let adult = match saved["adult"].as_str() {
        Some("always") => true,
        Some("focus") => active,
        _ => false,
    };
    let adult_sites: Vec<&str> = if adult {
        ADULT_SITES.iter().chain(ADULT_TLDS.iter()).copied().collect()
    } else {
        Vec::new()
    };
    serde_json::json!({"type": "focus", "active": active, "until": until, "sites": sites,
        "adult": adult_sites, "safeSearch": adult})
}

#[cfg(test)]
mod focus_reply_tests {
    use super::*;
    #[test]
    fn stale_or_missing_focus_files_block_nothing() {
        let dir = std::env::temp_dir().join(format!("buddy-focus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("focus.json");
        assert_eq!(focus_reply(&file, 1000)["active"], false);
        atomic(&file, &serde_json::json!({"active": true, "until": 2000, "sites": ["youtube.com"]})).unwrap();
        assert_eq!(focus_reply(&file, 1000)["active"], true);
        assert_eq!(focus_reply(&file, 1000)["sites"][0], "youtube.com");
        assert_eq!(focus_reply(&file, 2001)["active"], false);
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn adult_sites_block_always_or_only_during_focus() {
        let dir = std::env::temp_dir().join(format!("buddy-adult-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("focus.json");
        let blocked = |adult: &str, now: u64| {
            atomic(&file, &serde_json::json!({"active": true, "until": 2000, "sites": [], "adult": adult})).unwrap();
            let reply = focus_reply(&file, now);
            assert_eq!(reply["safeSearch"], reply["adult"].as_array().is_some_and(|a| !a.is_empty()));
            reply["adult"].as_array().is_some_and(|a| a.iter().any(|d| d == "pornhub.com") && a.iter().any(|d| d == "xxx"))
        };
        assert!(blocked("always", 5000), "always: even after focus ends");
        assert!(blocked("focus", 1000) && !blocked("focus", 5000));
        assert!(!blocked("off", 1000));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
