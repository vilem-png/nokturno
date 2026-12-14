/* Nokturno — nativní vrstva pro Mac a Windows.

   Frontend je TENTÝŽ index.html jako webová verze na GitHub Pages. Nativní appka k němu přidává
   tři věci, které prohlížeč neumí:

   1. Knihovna na disku (Dokumenty/Nokturno). Každý dokument se zrcadlí jako jeden .md soubor,
      aby nad nimi mohl pracovat Claude Code. Zdrojem pravdy zůstává úložiště appky (IndexedDB
      + Google Disk), složka je jen ke čtení pro Clauda a jako čitelná záloha.
   2. Claude Code s předplatným. Appka spouští nainstalovaný `claude` v režimu -p se stream-json
      výstupem, pracovní složka je knihovna. Claude smí jen číst (Read, Grep, Glob) a web,
      úpravy textu navrhuje a Vilém je potvrdí v appce.
   3. Přihlášení ke Google Disku. Google pouští zpátky jen na adresy zapsané v Google Cloud
      (http://localhost:8130/nokturno.html). Navigaci na tuhle adresu v okně zachytíme
      a token z #hash předáme stránce appky, nic na portu 8130 nemusí běžet.
*/

use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State, WebviewUrl, WebviewWindowBuilder};

/* ═══════════════ knihovna na disku ═══════════════ */

fn lib_dir(app: &AppHandle) -> Result<PathBuf, String> {
    let base = app
        .path()
        .document_dir()
        .or_else(|_| app.path().home_dir())
        .map_err(|e| e.to_string())?;
    let dir = base.join("Nokturno");
    std::fs::create_dir_all(&dir).map_err(|e| format!("Nejde založit {}: {e}", dir.display()))?;
    Ok(dir)
}

// Relativní cesta uvnitř knihovny: žádné „..“, žádný absolutní začátek.
fn safe_join(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let p = Path::new(rel);
    if rel.is_empty() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(format!("Neplatná cesta v knihovně: {rel}"));
    }
    Ok(dir.join(p))
}

#[tauri::command]
fn lib_info(app: AppHandle) -> Result<String, String> {
    Ok(lib_dir(&app)?.to_string_lossy().replace('\\', "/"))
}

#[tauri::command]
fn lib_write(app: AppHandle, rel: String, content: String) -> Result<bool, String> {
    let path = safe_join(&lib_dir(&app)?, &rel)?;
    // stejný obsah nepřepisujeme, ať se zbytečně nemění čas souboru
    if std::fs::read_to_string(&path).map(|s| s == content).unwrap_or(false) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&path, content).map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
fn lib_remove(app: AppHandle, rel: String) -> Result<(), String> {
    let dir = lib_dir(&app)?;
    let path = safe_join(&dir, &rel)?;
    if path.is_file() {
        std::fs::remove_file(&path).map_err(|e| e.to_string())?;
    }
    // prázdnou složku presetu uklidíme
    if let Some(parent) = path.parent() {
        if parent != dir {
            let _ = std::fs::remove_dir(parent);
        }
    }
    Ok(())
}

fn walk_md(dir: &Path, root: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            walk_md(&p, root, out);
        } else if name.ends_with(".md") {
            if let Ok(r) = p.strip_prefix(root) {
                out.push(r.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

#[tauri::command]
fn lib_list(app: AppHandle) -> Result<Vec<String>, String> {
    let dir = lib_dir(&app)?;
    let mut out = vec![];
    walk_md(&dir, &dir, &mut out);
    out.sort();
    Ok(out)
}

fn open_external(target: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let r = Command::new("open").arg(target).spawn();
    #[cfg(target_os = "windows")]
    let r = Command::new("explorer").arg(target).spawn();
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let r = Command::new("xdg-open").arg(target).spawn();
    r.map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
fn lib_reveal(app: AppHandle) -> Result<(), String> {
    open_external(&lib_dir(&app)?.to_string_lossy())
}

#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err("Otevřít jde jen webová adresa.".into());
    }
    open_external(&url)
}

/* ═══════════════ Claude Code ═══════════════ */

#[derive(Serialize)]
struct CcInfo {
    path: String,
    version: String,
}

fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

fn command_for(path: &Path) -> Command {
    // npm na Windows instaluje claude.cmd, ten jde spustit jen přes cmd
    let ext = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut c = if cfg!(windows) && (ext == "cmd" || ext == "bat") {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(path);
        c
    } else {
        Command::new(path)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: žádné blikající okno konzole
    }
    // Když appku pustí sám Claude Code (při vývoji), nesmí se dítě tvářit jako jeho podproces.
    if std::env::var_os("CLAUDECODE").is_some() {
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy().to_string();
            if k == "CLAUDECODE" || k.starts_with("CLAUDE_CODE_") || k.starts_with("CLAUDE_AGENT_SDK") || k == "ANTHROPIC_BASE_URL" {
                c.env_remove(k);
            }
        }
    }
    c
}

fn candidates() -> Vec<PathBuf> {
    let mut v = vec![];
    if let Some(h) = home() {
        if cfg!(windows) {
            v.push(h.join(".local/bin/claude.exe"));
            if let Some(a) = std::env::var_os("APPDATA") {
                v.push(PathBuf::from(a).join("npm/claude.cmd"));
            }
        } else {
            v.push(h.join(".local/bin/claude"));
            v.push(h.join(".claude/local/claude"));
            v.push(h.join(".npm-global/bin/claude"));
            v.push(h.join(".bun/bin/claude"));
        }
    }
    if !cfg!(windows) {
        v.push("/opt/homebrew/bin/claude".into());
        v.push("/usr/local/bin/claude".into());
    }
    // PATH procesu: z Finderu je na Macu krátká, z terminálu úplná
    if let Some(paths) = std::env::var_os("PATH") {
        for d in std::env::split_paths(&paths) {
            v.push(d.join(if cfg!(windows) { "claude.exe" } else { "claude" }));
        }
    }
    v
}

fn version_of(path: &Path) -> Option<String> {
    let out = command_for(path).arg("--version").stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).lines().next().unwrap_or("").trim().to_string())
}

#[tauri::command(async)]
fn cc_find(custom: Option<String>) -> Option<CcInfo> {
    let mut list: Vec<PathBuf> = vec![];
    if let Some(c) = custom.filter(|c| !c.trim().is_empty()) {
        list.push(PathBuf::from(c.trim()));
    }
    list.extend(candidates());
    for p in list {
        if p.is_file() {
            if let Some(version) = version_of(&p) {
                return Some(CcInfo { path: p.to_string_lossy().to_string(), version });
            }
        }
    }
    // poslední pokus: přihlašovací shell zná PATH z .zprofile / where na Windows
    #[cfg(not(windows))]
    let found = Command::new("/bin/zsh").args(["-lc", "command -v claude"]).output();
    #[cfg(windows)]
    let found = {
        use std::os::windows::process::CommandExt;
        Command::new("where").arg("claude").creation_flags(0x0800_0000).output()
    };
    let p = PathBuf::from(String::from_utf8_lossy(&found.ok()?.stdout).lines().next()?.trim());
    let version = version_of(&p)?;
    Some(CcInfo { path: p.to_string_lossy().to_string(), version })
}

#[derive(Default)]
struct Runs(Mutex<HashMap<String, Arc<Mutex<Child>>>>);

/* Jeden dotaz na Clauda. Každý řádek stream-json výstupu jde rovnou do kanálu,
   frontend si ho rozebere sám. Vrací návratový kód procesu. */
#[tauri::command(async)]
fn cc_run(
    app: AppHandle,
    runs: State<'_, Runs>,
    run_id: String,
    exe: String,
    args: Vec<String>,
    prompt: String,
    system: String,
    on_event: Channel<String>,
) -> Result<i32, String> {
    let cwd = lib_dir(&app)?;
    // systémový prompt jde přes soubor: dlouhý text s diakritikou a novými řádky v argumentu na Windows trpí
    let tmp = app.path().app_cache_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let sys_file = tmp.join(format!("system-{}.md", run_id.replace(|c: char| !c.is_ascii_alphanumeric(), "")));
    std::fs::write(&sys_file, &system).map_err(|e| e.to_string())?;

    let mut cmd = command_for(Path::new(&exe));
    cmd.args(&args)
        .arg("--append-system-prompt-file")
        .arg(&sys_file)
        .current_dir(&cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("Claude Code nejde spustit ({exe}): {e}"))?;
    let mut stdin = child.stdin.take().ok_or("chybí stdin")?;
    let stdout = child.stdout.take().ok_or("chybí stdout")?;
    let mut stderr = child.stderr.take().ok_or("chybí stderr")?;
    let child = Arc::new(Mutex::new(child));
    runs.0.lock().unwrap().insert(run_id.clone(), child.clone());

    std::thread::spawn(move || {
        let _ = stdin.write_all(prompt.as_bytes());
        // zavřením stdin pozná, že dotaz skončil
    });
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stderr.read_to_string(&mut s);
        s
    });
    for line in BufReader::new(stdout).lines() {
        match line {
            Ok(l) if !l.trim().is_empty() => {
                let _ = on_event.send(l);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let code = child.lock().unwrap().wait().map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
    runs.0.lock().unwrap().remove(&run_id);
    let _ = std::fs::remove_file(&sys_file);
    let err = err_thread.join().unwrap_or_default();
    if code != 0 && !err.trim().is_empty() {
        let tail: String = err.chars().rev().take(1500).collect::<Vec<_>>().into_iter().rev().collect();
        let _ = on_event.send(serde_json::json!({"type":"nk_stderr","text":tail}).to_string());
    }
    Ok(code)
}

#[tauri::command]
fn cc_stop(runs: State<'_, Runs>, run_id: String) {
    if let Some(c) = runs.0.lock().unwrap().get(&run_id) {
        let _ = c.lock().unwrap().kill();
    }
}

/* ═══════════════ okno a přihlášení ke Google Disku ═══════════════ */

const DRIVE_RETURN: &str = "http://localhost:8130/nokturno.html";
#[cfg(windows)]
const APP_PAGE: &str = "http://tauri.localhost/index.html";
#[cfg(not(windows))]
const APP_PAGE: &str = "tauri://localhost/index.html";

fn main_window(app: &AppHandle) -> tauri::Result<()> {
    let handle = app.clone();
    let mut b = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Nokturno")
        .inner_size(1280.0, 840.0)
        .min_inner_size(720.0, 480.0)
        .disable_drag_drop_handler()
        .on_navigation(move |url| {
            let s = url.as_str();
            if !s.starts_with(DRIVE_RETURN) {
                return true;
            }
            // návrat z Google: token v #hash předáme stránce appky, na localhost:8130 nic nejde
            let target = format!("{APP_PAGE}#{}", url.fragment().unwrap_or(""));
            let h = handle.clone();
            std::thread::spawn(move || {
                if let (Some(w), Ok(u)) = (h.get_webview_window("main"), target.parse()) {
                    let _ = w.navigate(u);
                }
            });
            false
        });
    // WKWebView se bez „Safari“ v user agentu Googlu jeví jako vestavěný prohlížeč a přihlášení odmítne
    #[cfg(target_os = "macos")]
    {
        b = b.user_agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15");
    }
    b.build()?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(Runs::default())
        .setup(|app| {
            main_window(app.handle())?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            lib_info, lib_write, lib_remove, lib_list, lib_reveal, open_url, cc_find, cc_run, cc_stop
        ])
        .run(tauri::generate_context!())
        .expect("Nokturno nejde spustit");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_join_odmitne_unik() {
        let d = Path::new("/tmp/knihovna");
        assert!(safe_join(d, "Film/Matrix.md").is_ok());
        assert!(safe_join(d, "Povídka/Žluťoučký kůň.md").is_ok());
        assert!(safe_join(d, "../ven.md").is_err());
        assert!(safe_join(d, "/etc/passwd").is_err());
        assert!(safe_join(d, "Film/../../ven.md").is_err());
        assert!(safe_join(d, "").is_err());
    }
}
