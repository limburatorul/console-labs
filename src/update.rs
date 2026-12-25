//! Updates from the releases on GitHub. The installer is run only when its size and SHA-256 are the ones GitHub
//! publishes for it; it closes every window of the program, puts the new files in place and starts the program again.

use std::io::Read;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
use windows::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows::Win32::System::Threading::{CREATE_NO_WINDOW, GetExitCodeProcess, INFINITE, WaitForSingleObject};
use windows::Win32::UI::Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, Owned, PCWSTR, w};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = "https://api.github.com/repos/limburatorul/console-labs/releases/latest";
const FILES: &str = "https://github.com/limburatorul/console-labs/releases/download/";

#[derive(Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    url: String,
    size: usize,
    sha256: String,
}

/// Only a copy put there by the installer updates itself, not one built from the source.
pub fn installed() -> bool {
    std::env::current_exe().is_ok_and(|exe| exe.with_file_name("unins000.exe").exists())
}

/// Windows' own curl; its output, or what it said went wrong.
fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    // -q first: a .curlrc of the user's changes nothing here
    let out = Command::new(crate::system_file("curl.exe"))
        .args(["-q", "-sSfL", "--proto", "=https", "--connect-timeout", "30", "--max-time", "900", "-A", "ConsoleLabs"]).args(args)
        .creation_flags(CREATE_NO_WINDOW.0).output().map_err(|e| e.to_string())?;
    if out.status.success() { Ok(out.stdout) } else { Err(String::from_utf8_lossy(&out.stderr).trim().into()) }
}

/// The value of `key` in `json`, searched from `from`, and where it ends: a string's text, or a number as written.
fn field<'a>(json: &'a str, from: usize, key: &str) -> Option<(&'a str, usize)> {
    let key = format!("\"{key}\":");
    let at = json.get(from..)?.find(&key)? + from + key.len();
    let rest = json[at..].trim_start();
    let start = json.len() - rest.len();
    match rest.strip_prefix('"') {
        Some(text) => text.find('"').map(|end| (&text[..end], start + end + 2)),
        None => rest.find([',', '}']).map(|end| (rest[..end].trim(), start + end)),
    }
}

/// The release in GitHub's answer and its installer. An asset's size, digest and address follow its name, the address
/// last. One without a SHA-256, or served from elsewhere, is as good as none.
fn parse(json: &str) -> Option<Release> {
    let version = field(json, 0, "tag_name")?.0.trim_start_matches('v').to_string();
    let mut from = 0;
    while let Some((name, after)) = field(json, from, "name") {
        from = after;
        if !name.ends_with("-setup.exe") { continue }
        let (url, end) = field(json, after, "browser_download_url")?;
        let asset = &json[..end];
        let size = field(asset, after, "size")?.0.parse().ok()?;
        let sha256 = field(asset, after, "digest")?.0.strip_prefix("sha256:")?.to_ascii_lowercase();
        return url.starts_with(FILES).then(|| Release { version, url: url.into(), size, sha256 });
    }
    None
}

/// 1.0.10 is newer than 1.0.9.
fn newer(a: &str, b: &str) -> bool {
    let numbers = |v: &str| v.split('.').map(|n| n.parse().unwrap_or(0)).collect::<Vec<u32>>();
    numbers(a) > numbers(b)
}

/// The latest release when it is newer than this program.
pub fn check() -> Result<Option<Release>, String> {
    let json = curl(&["-H", "Accept: application/vnd.github+json", LATEST])?;
    let release = parse(&String::from_utf8_lossy(&json)).ok_or("GitHub's answer has no installer in it.")?;
    Ok(newer(&release.version, VERSION).then_some(release))
}

fn verify(file: &[u8], release: &Release) -> Result<(), String> {
    if file.len() != release.size { return Err("The download is incomplete.".into()) }
    let mut hash = [0; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, file, &mut hash) }.ok().map_err(|e| e.to_string())?;
    let hash: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    if hash == release.sha256 { Ok(()) } else { Err("The download is not the file GitHub published.".into()) }
}

/// Runs a program that asks for administrator rights, which only the shell can start, and waits for its exit code.
fn elevated(path: &Path, parameters: PCWSTR) -> windows::core::Result<u32> {
    let path = HSTRING::from(path);
    let mut run = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpFile: PCWSTR(path.as_ptr()),
        lpParameters: parameters,
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let mut code = 0;
    unsafe {
        ShellExecuteExW(&mut run)?;
        let process = Owned::new(run.hProcess);
        WaitForSingleObject(*process, INFINITE);
        GetExitCodeProcess(*process, &mut code)?;
    }
    Ok(code)
}

/// Downloads the installer and runs it. When all goes well it closes this program too, so this only comes back with
/// what went wrong.
pub fn install(release: &Release) -> String {
    let run = || -> Result<String, String> {
        let path = std::env::temp_dir().join("ConsoleLabs-setup.exe");
        curl(&["-o", &path.to_string_lossy(), &release.url])?;
        // held open until the installer is done: nobody can swap the file between the check and the start
        let mut file = std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(&path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        verify(&bytes, release)?;
        let code = elevated(&path, w!("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART")).map_err(|e| e.message())?;
        Ok(format!("The installer stopped (code {code})."))
    };
    run().unwrap_or_else(|e| e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_answers() {
        // the shape of GitHub's answer: the release's own name before the assets, the uploader inside each, the notes last
        let json = |digest: &str, from: &str| format!(r#"{{"url":"x","tag_name":"v1.2.0","name":"Console Labs 1.2.0","assets":[
            {{"url":"a","name":"notes.txt","uploader":{{"login":"l"}},"size":5,"digest":"sha256:00","browser_download_url":"https://x/a"}},
            {{"url":"b","name":"ConsoleLabs-1.2.0-setup.exe","uploader":{{"login":"l"}},"size":3,"digest":{digest},"browser_download_url":"{from}v1.2.0/s.exe"}}
            ],"body":"\"name\":\"fake-setup.exe\""}}"#);
        let abc = "BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD";
        let release = parse(&json(&format!("\"sha256:{abc}\""), FILES)).unwrap();
        assert_eq!((release.version.as_str(), release.size, release.url.as_str()), ("1.2.0", 3, &*format!("{FILES}v1.2.0/s.exe")));
        assert_eq!(verify(b"abc", &release), Ok(()));
        assert!(verify(b"abd", &release).is_err() && verify(b"abcd", &release).is_err());

        assert_eq!(parse(&json("null", FILES)), None);
        assert_eq!(parse(&json("\"sha256:00\"", "https://example.com/")), None);
        assert_eq!(parse(r#"{"tag_name":"v3.0.0","name":"x","assets":[]}"#), None);
        assert_eq!(parse("<html>"), None);
        assert!(newer("1.0.10", "1.0.9") && newer("2.0.0", "1.9.9") && !newer("1.0.0", "1.0.0") && !newer("1.0.9", "1.1.0"));
    }
}
