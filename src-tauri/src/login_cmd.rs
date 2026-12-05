//! Captcha-aware login: complete sign-in on the server's own origin.
//!
//! Why a window instead of in-page widgets: strong login captchas
//! (`turnstile`, `hcaptcha`, `recaptcha*`, `geetest-v4`, `tencent`) bind the
//! widget to the *hostname of the page that renders it*. A Tauri webview is
//! served from `http(s)://tauri.localhost`, so a widget rendered inside the pet
//! would be rejected by the vendor (Turnstile: client error `110200`,
//! "domain not authorized") unless every operator added that hostname to their
//! widget config. Loading the server's own `/login` page keeps the widget on the
//! hostname it was registered for, so no vendor-side configuration is needed.
//!
//! Hand-off without granting the remote page any Tauri IPC: the page's JWT is
//! read by an init script (it lives in `localStorage["auth_token"]`, the same
//! key the dashboard uses) and mirrored into `document.title` behind a marker
//! prefix. Rust picks the marker up via `on_document_title_changed` and restores
//! the real title immediately, so the token is only held for one event hop.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use std::time::Duration;

use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindowBuilder};

/// Prefix mirroring the token into the document title.
const TITLE_MARKER: &str = "octop-pet-login:";
const LOGIN_WINDOW_LABEL: &str = "login";
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

type LoginResult = Result<String, String>;

static LOGIN_SENDER: Mutex<Option<std::sync::mpsc::Sender<LoginResult>>> = Mutex::new(None);
static LOGIN_OPEN: AtomicBool = AtomicBool::new(false);

/// Read the dashboard JWT out of the page the operator just signed in on.
///
/// The dashboard keeps it in `localStorage["auth_token"]`; "remember me" off
/// moves it to `sessionStorage`, so both are probed. Any pre-existing token is
/// dropped first: this window exists because the credential we hold was rejected,
/// so a leftover value would be captured again and the form would never show.
/// The script is re-armed on a timer because the SPA rewrites the title on its
/// own navigations.
fn token_harvest_script() -> String {
    format!(
        r#"(function () {{
  var MARKER = {marker};
  var cleared = false;
  function found(token) {{
    if (!token) return;
    try {{
      if (document.title !== MARKER + token) document.title = MARKER + token;
    }} catch (e) {{}}
  }}
  function check() {{
    try {{
      if (!cleared) {{
        cleared = true;
        localStorage.removeItem('auth_token');
        sessionStorage.removeItem('auth_token');
      }}
      found(localStorage.getItem('auth_token') || sessionStorage.getItem('auth_token') || '');
    }} catch (e) {{}}
  }}
  // The dashboard can swap the token on a sliding renew; keep watching.
  setInterval(check, 400);
  check();
}})();"#,
        marker = json_string(TITLE_MARKER)
    )
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

fn normalize_base(base_url: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("服务地址不能为空".into());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("服务地址必须以 http:// 或 https:// 开头".into());
    }
    Ok(trimmed.to_string())
}

/// Send the final result (token or abort) to the waiting command, at most once.
fn settle(result: LoginResult) {
    let sender = LOGIN_SENDER.lock().ok().and_then(|mut slot| slot.take());
    if let Some(sender) = sender {
        let _ = sender.send(result);
    }
}

/// Called from the global window-event hook when the login window goes away.
pub fn cancel_pending(reason: &str) {
    if LOGIN_OPEN.swap(false, Ordering::SeqCst) {
        settle(Err(reason.to_string()));
    }
}

fn close_login_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = window.close();
    }
}

/// Open `<base>/login`, wait for the operator to finish signing in, return the JWT.
///
/// Requires the server to serve the dashboard bundle at `/login` (stock Octop
/// does). Password-only sign-in on a `slider` server never reaches this path —
/// callers check `GET /api/auth/captcha` first.
#[tauri::command]
pub async fn login_via_browser(app: AppHandle, base_url: String) -> Result<String, String> {
    let base = normalize_base(&base_url)?;
    if LOGIN_OPEN.swap(true, Ordering::SeqCst) {
        return Err("登录窗口已打开".into());
    }
    if let Some(existing) = app.get_webview_window(LOGIN_WINDOW_LABEL) {
        let _ = existing.close();
    }

    let (sender, receiver) = std::sync::mpsc::channel::<LoginResult>();
    if let Ok(mut slot) = LOGIN_SENDER.lock() {
        *slot = Some(sender);
    }

    let login_url = format!("{base}/login");
    let url = match login_url.parse() {
        Ok(url) => url,
        Err(error) => {
            LOGIN_OPEN.store(false, Ordering::SeqCst);
            cancel_pending("服务地址无效");
            return Err(format!("服务地址无效: {error}"));
        }
    };

    let app_for_title = app.clone();
    let built = WebviewWindowBuilder::new(&app, LOGIN_WINDOW_LABEL, WebviewUrl::External(url))
        .title("登录 Octop")
        .inner_size(900.0, 680.0)
        .min_inner_size(420.0, 420.0)
        .center()
        .initialization_script(token_harvest_script())
        .on_document_title_changed(move |window, title| {
            let Some(token) = title.strip_prefix(TITLE_MARKER) else {
                return;
            };
            let token = token.trim().to_string();
            if token.is_empty() {
                return;
            }
            // Restore the real title before anything else can paint the marker.
            let _ = window.set_title("登录 Octop");
            if LOGIN_OPEN.swap(false, Ordering::SeqCst) {
                settle(Ok(token));
                if let Some(window) = app_for_title.get_webview_window(LOGIN_WINDOW_LABEL) {
                    let _ = window.close();
                }
            }
        })
        .build();

    if let Err(error) = built {
        LOGIN_OPEN.store(false, Ordering::SeqCst);
        cancel_pending("无法打开登录窗口");
        return Err(format!("无法打开登录窗口: {error}"));
    }

    // Block a worker thread, not the UI thread, while the operator types.
    let outcome =
        tauri::async_runtime::spawn_blocking(move || receiver.recv_timeout(LOGIN_TIMEOUT)).await;

    LOGIN_OPEN.store(false, Ordering::SeqCst);
    // Drop any late sender so a stale title event cannot resolve a newer call.
    if let Ok(mut slot) = LOGIN_SENDER.lock() {
        *slot = None;
    }
    close_login_window(&app);

    match outcome {
        Ok(Ok(result)) => result,
        Ok(Err(std::sync::mpsc::RecvTimeoutError::Timeout)) => Err("登录等待超时".into()),
        Ok(Err(_)) => Err("登录窗口已关闭".into()),
        Err(error) => Err(format!("等待登录结果失败: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_trailing_slashes() {
        assert_eq!(
            normalize_base("https://octop.example.com/").unwrap(),
            "https://octop.example.com"
        );
    }

    #[test]
    fn rejects_non_http_schemes() {
        assert!(normalize_base("octop.example.com").is_err());
        assert!(normalize_base("  ").is_err());
    }

    #[test]
    fn harvest_script_reads_the_dashboard_keys() {
        let script = token_harvest_script();
        assert!(script.contains("localStorage.getItem('auth_token')"));
        assert!(script.contains("sessionStorage.getItem('auth_token')"));
        assert!(script.contains(TITLE_MARKER));
    }
}
