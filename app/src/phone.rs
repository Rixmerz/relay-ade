//! The phone page: a small web page with each session's state and queue and
//! a "Pass now" button, to unblock a session away from the desk. It listens
//! on 127.0.0.1 only and every request carries a secret token, so reaching
//! it from a phone takes a tunnel the user sets up (Tailscale, SSH), never
//! an open port. It talks to Relay through `relay ctl`'s socket, the same
//! path every other driver uses.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

/// Off answers every request with 403: the listener cannot be unbound
/// without ending its thread, but it stops serving at once.
pub static ON: AtomicBool = AtomicBool::new(false);

/// "1" when the page is on.
pub const ENABLED: &str = "phone_page";
/// The secret every request must carry as `?t=`.
pub const TOKEN: &str = "phone_token";
pub const PORT: u16 = 8765;
const PORT_TRIES: u16 = 10;
const CLIENT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
/// Bytes read of a request; only its first line matters.
const REQUEST_MAX: u64 = 8 * 1024;

/// Starts the page's listener thread. Returns the address, or why not.
pub fn serve(token: String) -> Result<String, String> {
    // The first free port of a few: another program may hold the usual one.
    let listener = (PORT..PORT + PORT_TRIES)
        .find_map(|p| TcpListener::bind(("127.0.0.1", p)).ok())
        .ok_or_else(|| format!("ports {PORT}-{} are all in use", PORT + PORT_TRIES - 1))?;
    let addr = listener
        .local_addr()
        .map_err(|e| e.to_string())?
        .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let token = token.clone();
            std::thread::spawn(move || {
                if let Err(e) = answer(stream, &token) {
                    log::debug!("phone page: {e}");
                }
            });
        }
    });
    Ok(addr)
}

/// The request line's path and query, as `("/pass", [("t","..")])`.
fn parse_target(target: &str) -> (String, Vec<(String, String)>) {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let pairs = query
        .split('&')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (path.to_string(), pairs)
}

fn param<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

/// Compares without stopping at the first different byte.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

fn answer(stream: TcpStream, token: &str) -> std::io::Result<()> {
    let mut out = stream.try_clone()?;
    // A client that connects and says nothing, or never stops, ends here.
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let mut line = String::new();
    BufReader::new(stream.take(REQUEST_MAX)).read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (path, pairs) = parse_target(target);
    if !ON.load(Ordering::Relaxed) || !param(&pairs, "t").is_some_and(|t| same(t, token)) {
        return respond(&mut out, "403 Forbidden", "text/plain", "Forbidden");
    }
    match (method, path.as_str()) {
        ("GET", "/") => respond(&mut out, "200 OK", "text/html; charset=utf-8", &page(token)),
        ("POST", "/pass") => {
            let sid = param(&pairs, "session").and_then(|s| s.parse::<i64>().ok());
            let id = param(&pairs, "id").and_then(|s| s.parse::<i64>().ok());
            if let (Some(sid), Some(id)) = (sid, id) {
                let r = ctl(&json!({"cmd": "card", "action": "pass", "session": sid, "id": id}));
                if let Some(e) = r["error"].as_str() {
                    let body = format!(
                        "<!DOCTYPE html><meta name=viewport content=\"width=device-width,initial-scale=1\"><p>Not sent: {}</p><p><a href=\"/?t={token}\">Back</a></p>",
                        esc(e)
                    );
                    return respond(&mut out, "409 Conflict", "text/html; charset=utf-8", &body);
                }
            }
            let loc = format!("/?t={token}");
            write!(
                out,
                "HTTP/1.1 303 See Other\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        }
        _ => respond(&mut out, "404 Not Found", "text/plain", "Not found"),
    }
}

fn respond(out: &mut TcpStream, status: &str, kind: &str, body: &str) -> std::io::Result<()> {
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn ctl(req: &Value) -> Value {
    let Ok(mut s) = UnixStream::connect(crate::control::socket_path()) else {
        return json!({"error": "Relay is not answering"});
    };
    if writeln!(s, "{req}").is_err() {
        return json!({"error": "cannot send"});
    }
    let mut line = String::new();
    let _ = BufReader::new(s).read_line(&mut line);
    serde_json::from_str(&line).unwrap_or(json!({"error": "no answer"}))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(token: &str) -> String {
    html(token, &ctl(&json!({"cmd": "state"})))
}

/// The page for what `relay ctl state` answered.
fn html(token: &str, state: &Value) -> String {
    let mut body = String::new();
    for s in state["sessions"].as_array().into_iter().flatten() {
        let sid = s["id"].as_i64().unwrap_or(0);
        let name = esc(&format!(
            "{} / {}",
            s["project"].as_str().unwrap_or(""),
            s["name"].as_str().unwrap_or("")
        ));
        let needs = s["needs_you"].as_str().map(esc);
        body.push_str(&format!("<section><h2>{name}</h2>"));
        if let Some(n) = needs {
            body.push_str(&format!("<p class=need>Needs you: {n}</p>"));
        }
        if let Some(leg) = s["held_by_red"].as_str().map(esc) {
            body.push_str(&format!("<p class=red>The tests fail after: {leg}</p>"));
        }
        for g in s["goals"].as_array().into_iter().flatten() {
            let status = g["status"].as_str().unwrap_or("");
            if status == "Done" {
                continue;
            }
            let text = esc(g["text"].as_str().unwrap_or(""));
            let id = g["id"].as_i64().unwrap_or(0);
            // A review stop is a place in the queue: there is nothing to send.
            let stop = g["checkpoint"].as_bool().unwrap_or(false);
            let words = match status {
                "Doing" => "Running",
                _ if stop => "Review stop",
                _ => "Waiting",
            };
            let button = if status == "Queued" && !stop {
                format!(
                    "<form method=post action=\"/pass?t={token}&session={sid}&id={id}\"><button>Pass now</button></form>"
                )
            } else {
                String::new()
            };
            body.push_str(&format!(
                "<div class=leg><span>{words}</span> {text}{button}</div>"
            ));
        }
        body.push_str("</section>");
    }
    if body.is_empty() {
        body = "<p>No sessions.</p>".into();
    }
    let p = crate::theme::palette();
    let [bg, text, muted, line, baton, on_baton, brick] = [
        p.canvas, p.text, p.muted, p.line, p.baton, p.canvas, p.brick,
    ]
    .map(crate::theme::css);
    format!(
        "<!DOCTYPE html><html lang=en><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Relay</title>\
<style>body{{font:16px/1.5 system-ui,sans-serif;margin:16px;background:{bg};color:{text}}}h2{{font-size:18px;margin:16px 0 4px}}\
.leg{{padding:10px 0;border-top:1px solid {line}}}.leg span{{color:{muted};font-size:14px;margin-right:6px}}\
.need{{font-weight:600}}.red{{color:{brick}}}button{{min-height:44px;margin-top:6px;padding:0 16px;font:inherit;background:{baton};color:{on_baton};border:0;border-radius:6px}}\
a{{color:{text}}}</style><h1>Relay</h1><p><a href=\"/?t={token}\">Refresh</a></p>{body}</html>"
    )
}

impl crate::App {
    /// Starts the phone page once, making its token the first time.
    pub(crate) fn start_phone(&mut self) {
        ON.store(true, Ordering::Relaxed);
        if self.phone_addr.is_some() {
            return;
        }
        let token = match self.store.setting(TOKEN).ok().flatten() {
            Some(t) if !t.is_empty() => t,
            _ => {
                let t = uuid::Uuid::new_v4().simple().to_string();
                let r = self.store.set_setting(TOKEN, &t);
                self.report(r);
                t
            }
        };
        match serve(token.clone()) {
            Ok(addr) => self.phone_addr = Some(format!("http://{addr}/?t={token}")),
            Err(e) => self.error = Some(format!("Phone page: {e}")),
        }
    }

    pub(crate) fn phone_enabled(&self) -> bool {
        self.store.setting(ENABLED).ok().flatten().as_deref() == Some("1")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_is_required_and_compared_whole() {
        let (path, pairs) = parse_target("/pass?t=abc&session=2&id=5");
        assert_eq!(path, "/pass");
        assert_eq!(param(&pairs, "session"), Some("2"));
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        assert_eq!(param(&parse_target("/").1, "t"), None);
    }

    #[test]
    fn the_page_offers_to_send_only_what_can_be_sent() {
        let leg = |id: i64, status: &str, stop: bool| json!({"id": id, "text": format!("leg {id}"), "status": status, "checkpoint": stop});
        let state = json!({"sessions": [{
            "id": 7, "project": "shop", "name": "api", "held_by_red": "leg <1>",
            "goals": [leg(1, "Done", false), leg(2, "Doing", false), leg(3, "Queued", true), leg(4, "Queued", false)],
        }]});
        let page = html("abc", &state);
        assert_eq!(page.matches("Pass now").count(), 1);
        assert!(page.contains("/pass?t=abc&session=7&id=4"));
        assert!(page.contains("The tests fail after: leg &lt;1&gt;"));
        for words in ["Running", "Review stop", "Waiting"] {
            assert!(page.contains(words), "{words}");
        }
        if let Some(to) = std::env::var_os("RELAY_PHONE_HTML") {
            std::fs::write(to, page).unwrap();
        }
    }

    #[test]
    fn page_text_is_escaped() {
        assert_eq!(esc("<b>\"x\" & y"), "&lt;b&gt;&quot;x&quot; &amp; y");
    }
}
