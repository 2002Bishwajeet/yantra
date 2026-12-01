//! `yantra passkey` and `yantra session`: the owner's devices, on the hub
//! ([ADR-0044](../../../docs/adr/0044-a-write-needs-the-owners-passkey.md)
//! decisions 2 and 9). They speak HTTP on `yantrad`'s socket, where the
//! kernel names the account (ADR-0042), so they need no passkey (decision 10).
//!
//! `yantra delegation`, and `yantra chat` and `yantra mcp` for a delegate,
//! use the same socket
//! ([ADR-0049](../../../docs/adr/0049-the-owner-delegates-chat-threads-to-a-hub-account.md)
//! decisions 11 and 13).

use std::io::{Read as _, Write as _};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

pub const SOCKET: &str = "/run/yantra/yantrad.sock";

/// What the person reads when there is no socket here.
const NOT_THE_HUB: &str = "run this on the hub, where yantrad runs, as the yantra account: \
                           ssh <hub> sudo -u yantra yantra passkey code";

/// How long a request with no wait in it may take.
const WITHIN: Duration = Duration::from_secs(30);

/// One request on the socket at `socket`: the status and the body.
pub fn send(socket: &Path, method: &str, path: &str) -> Result<(u16, String), String> {
    request(socket, method, path, &[], None, WITHIN)
}

/// [`send`] with `headers`, a JSON `body` when there is one, and `within` as
/// its limit, for a prompt that waits on ssh and a wait for a turn's end.
pub fn request(
    socket: &Path,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
    within: Duration,
) -> Result<(u16, String), String> {
    let mut stream = UnixStream::connect(socket).map_err(|error| {
        format!(
            "no yantrad at {} ({error}): {NOT_THE_HUB}",
            socket.display()
        )
    })?;
    let _ = stream.set_read_timeout(Some(within));
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: yantra\r\nConnection: close\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    if body.is_some() {
        head.push_str("Content-Type: application/json\r\n");
    }
    let body = body.unwrap_or_default();
    write!(stream, "{head}Content-Length: {}\r\n\r\n{body}", body.len())
        .map_err(|error| format!("could not write to yantrad: {error}"))?;
    let mut answer = Vec::new();
    stream
        .read_to_end(&mut answer)
        .map_err(|error| format!("yantrad did not answer: {error}"))?;
    parse(&String::from_utf8_lossy(&answer))
}

/// The status line's code and the body, which may be chunked.
fn parse(answer: &str) -> Result<(u16, String), String> {
    let (head, body) = answer
        .split_once("\r\n\r\n")
        .ok_or("yantrad sent half an answer")?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .ok_or("yantrad sent no status")?;
    let chunked = head
        .lines()
        .any(|line| line.eq_ignore_ascii_case("transfer-encoding: chunked"));
    Ok((
        status,
        if chunked {
            unchunk(body)
        } else {
            body.to_owned()
        },
    ))
}

fn unchunk(mut body: &str) -> String {
    let mut out = String::new();
    while let Some((size, rest)) = body.split_once("\r\n") {
        let Ok(size) = usize::from_str_radix(size.trim(), 16) else {
            break;
        };
        if size == 0 || rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        body = rest[size..].trim_start_matches("\r\n");
    }
    out
}

/// A 2xx body, or the daemon's own words for a refusal.
pub fn call(socket: &Path, method: &str, path: &str) -> Result<String, String> {
    answered(send(socket, method, path)?)
}

/// [`call`] with a JSON `body`, for a prompt. It waits as long as a turn may
/// take to start on a machine that is slow to answer.
pub fn post(socket: &Path, path: &str, body: &Value) -> Result<String, String> {
    let body = body.to_string();
    answered(request(
        socket,
        "POST",
        path,
        &[],
        Some(&body),
        START_WITHIN,
    )?)
}

/// A turn that starts waits up to 60 s for its thread, and ssh takes its own time.
pub const START_WITHIN: Duration = Duration::from_secs(120);

pub fn answered((status, body): (u16, String)) -> Result<String, String> {
    if (200..300).contains(&status) {
        Ok(body)
    } else {
        Err(format!("yantrad answered {status}: {}", body.trim()))
    }
}

/// `%`-escapes everything but unreserved characters, for a passkey's name.
pub fn segment(name: &str) -> String {
    name.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// `GET /api/passkey` in lines a person reads.
pub fn listed(body: &str) -> Result<String, String> {
    let listed: Value =
        serde_json::from_str(body).map_err(|error| format!("yantrad sent no list: {error}"))?;
    let mut out = String::new();
    if let Some(id) = listed["relying_party"].as_str() {
        out.push_str(&format!("Passkeys work at {id}.\n"));
    }
    let keys = listed["passkeys"].as_array().cloned().unwrap_or_default();
    if keys.is_empty() {
        out.push_str("No passkey is enrolled. Run yantra passkey code to add one.\n");
    }
    for key in keys {
        out.push_str(&format!(
            "passkey  {}  made {}\n",
            key["name"].as_str().unwrap_or("?"),
            when(&key["made"])
        ));
    }
    for session in listed["sessions"].as_array().cloned().unwrap_or_default() {
        let how = if session["read_only"] == true {
            "reads only".to_owned()
        } else {
            format!("with {}", session["passkey"].as_str().unwrap_or("?"))
        };
        out.push_str(&format!(
            "session  {}  {} {how}  ends {}\n",
            session["id"].as_str().unwrap_or("?"),
            session["device"].as_str().unwrap_or("?"),
            when(&session["ends"])
        ));
    }
    Ok(out)
}

/// `GET /api/delegations` in lines a person reads: each delegation, then how
/// often it was used and each call it was refused.
pub fn delegations(body: &str) -> Result<String, String> {
    let listed: Value =
        serde_json::from_str(body).map_err(|error| format!("yantrad sent no list: {error}"))?;
    let rows = listed["delegations"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if rows.is_empty() {
        return Ok(
            "No account holds a delegation. The owner approves one in the dashboard: Settings, Delegations.\n"
                .to_owned(),
        );
    }
    let mut out = String::new();
    for row in rows {
        let names = |key: &str| -> Vec<String> {
            let rows = row["workspaces"].as_array().cloned().unwrap_or_default();
            rows.iter()
                .filter_map(|workspace| workspace[key].as_str().map(str::to_owned))
                .collect()
        };
        let account = row["account"].as_str().unwrap_or("?");
        out.push_str(&format!(
            "delegation  {account}  {}  in {}  ends {}  approved with {}\n",
            row["mode"].as_str().unwrap_or("?"),
            names("name").join(", "),
            when(&row["ends"]),
            row["passkey"].as_str().unwrap_or("?"),
        ));
        let uses = row["uses"].as_array().map_or(0, Vec::len);
        out.push_str(&format!("  {uses} uses since yantrad started\n"));
        for refused in row["refused"].as_array().cloned().unwrap_or_default() {
            out.push_str(&format!(
                "  refused {}  {}  {}\n",
                refused["status"],
                refused["action"].as_str().unwrap_or("?"),
                refused["said"].as_str().unwrap_or_default(),
            ));
        }
    }
    Ok(out)
}

/// A delegated thread's answer in lines a person reads: `thread`, `state`
/// and, when a task has read them, the pull request and the last message.
pub fn delegated(body: &str) -> Result<String, String> {
    let thread: Value =
        serde_json::from_str(body).map_err(|error| format!("yantrad sent no thread: {error}"))?;
    let id = thread["thread"]
        .as_str()
        .ok_or("yantrad sent no thread id")?;
    let mut out = format!(
        "thread:    {id}\nworkspace: {}\nstate:     {}\n",
        thread["workspace"].as_str().unwrap_or("?"),
        thread["state"].as_str().unwrap_or("?"),
    );
    if thread["queued"] == true {
        out.push_str("The prompt waits for the running turn to end.\n");
    }
    if let Some(pull) = thread["pull"].as_str() {
        out.push_str(&format!("pull:      {pull}\n"));
    }
    if let Some(said) = thread["lastMessage"].as_str() {
        out.push_str(&format!("\n{said}\n"));
    }
    Ok(out)
}

/// `POST /api/sessions/read/{name}`: the token on a line of its own, then
/// what to do with it. The daemon keeps only its hash, so this is its one showing.
pub fn read_only(body: &str) -> Result<String, String> {
    let made: Value =
        serde_json::from_str(body).map_err(|error| format!("yantrad sent no session: {error}"))?;
    let token = made["token"].as_str().ok_or("yantrad sent no token")?;
    Ok(format!(
        "{token}\nSave it on the laptop as ~/.config/yantra/walk-session with mode 600. \
         It shows once, reads only and ends on {}.",
        when(&made["session"]["ends"])
    ))
}

fn when(seconds: &Value) -> String {
    seconds
        .as_i64()
        .and_then(|seconds| time::OffsetDateTime::from_unix_timestamp(seconds).ok())
        .map(|at| at.date().to_string())
        .unwrap_or_else(|| "?".to_owned())
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_and_a_chunked_answer_read_the_same() {
        let plain = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nhello";
        let chunked =
            "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n";

        assert_eq!(parse(plain), Ok((200, "hello".to_owned())));
        assert_eq!(parse(chunked), Ok((200, "hello".to_owned())));
    }

    #[test]
    fn a_name_with_a_space_is_one_path_segment() {
        assert_eq!(segment("Biswa's iPhone"), "Biswa%27s%20iPhone");
        assert_eq!(segment("../x"), "..%2Fx");
    }

    #[test]
    fn no_socket_says_to_run_it_on_the_hub() {
        let said =
            send(Path::new("/nowhere/yantrad.sock"), "GET", "/api/passkey").expect_err("no socket");

        assert!(said.contains("run this on the hub"), "{said}");
    }

    #[test]
    fn the_list_names_the_relying_party_each_passkey_and_each_session() {
        let body = r#"{"relying_party":"hub.example.ts.net",
            "passkeys":[{"name":"iPhone","made":1762819200}],
            "sessions":[{"id":"ab12","passkey":"iPhone","device":"Mac","made":1762819200,
                         "ends":1765411200,"this_device":false}]}"#;

        let out = listed(body).expect("a list");

        assert!(out.contains("hub.example.ts.net"), "{out}");
        assert!(out.contains("passkey  iPhone  made 2025-11-11"), "{out}");
        assert!(
            out.contains("session  ab12  Mac with iPhone  ends 2025-12-11"),
            "{out}"
        );
    }

    #[test]
    fn the_list_marks_a_read_only_session() {
        let body = r#"{"passkeys":[{"name":"iPhone","made":1762819200}],
            "sessions":[{"id":"cd34","passkey":"","device":"walk","made":1762819200,
                         "ends":1765411200,"this_device":false,"read_only":true}]}"#;

        let out = listed(body).expect("a list");

        assert!(
            out.contains("session  cd34  walk reads only  ends 2025-12-11"),
            "{out}"
        );
    }

    #[test]
    fn the_delegation_list_names_each_account_its_scope_and_its_refused_calls() {
        let body = r#"{"hub":"yantra-box","delegations":[{"account":"biswa","passkey":"iPhone",
            "made":1796083200,"ends":1796688000,"mode":"auto-accept-edits",
            "workspaces":[{"name":"mcp-gateway","machine":"cachyos-g14","repo":"o/mcp-gateway"},
                          {"name":"site","machine":"mac","repo":"o/site"}],
            "uses":[{"at":1,"action":"start"}],
            "refused":[{"at":2,"action":"GET /workspaces","status":403,"said":"outside the delegated routes"}]}]}"#;

        let out = delegations(body).expect("a list");

        assert!(
            out.contains("delegation  biswa  auto-accept-edits  in mcp-gateway, site  ends 2026-12-08  approved with iPhone"),
            "{out}"
        );
        assert!(out.contains("  1 uses since yantrad started"), "{out}");
        assert!(
            out.contains("  refused 403  GET /workspaces  outside the delegated routes"),
            "{out}"
        );
        let none = delegations(r#"{"hub":null,"delegations":[]}"#).expect("a list");
        assert!(none.contains("Settings, Delegations"), "{none}");
    }

    #[test]
    fn a_delegated_thread_prints_its_id_its_state_and_what_the_agent_said_last() {
        let sent = delegated(
            r#"{"thread":"0a1b","workspace":"web","state":"running","queued":true,
            "pull":null,"lastMessage":null}"#,
        )
        .expect("a thread");
        assert_eq!(
            sent,
            "thread:    0a1b\nworkspace: web\nstate:     running\nThe prompt waits for the running turn to end.\n"
        );

        let read = delegated(
            r#"{"thread":"0a1b","workspace":"web","state":"idle",
            "pull":"https://github.com/o/r/pull/7","lastMessage":"Fixed in a.rs."}"#,
        )
        .expect("a thread");
        assert!(
            read.contains("pull:      https://github.com/o/r/pull/7\n\nFixed in a.rs.\n"),
            "{read}"
        );
        assert!(delegated("{}").is_err(), "no thread id");
    }

    /// A stub of `yantrad`'s socket that answers one request with what it heard.
    fn stub(label: &str) -> std::path::PathBuf {
        use std::io::{BufRead as _, BufReader};
        use std::os::unix::net::UnixListener;

        let path = std::env::temp_dir().join(format!("yantra-{label}-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).expect("a socket");
        std::thread::spawn(move || {
            let (stream, _) = listener.accept().expect("a caller");
            let mut reader = BufReader::new(stream);
            let (mut head, mut length) = (String::new(), 0usize);
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).expect("a line");
                if let Some(n) = line.to_lowercase().strip_prefix("content-length: ") {
                    length = n.trim().parse().expect("a length");
                }
                if line == "\r\n" {
                    break;
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).expect("the body");
            let heard = serde_json::json!({"head": head, "body": String::from_utf8_lossy(&body)});
            let heard = heard.to_string();
            write!(
                reader.get_mut(),
                "HTTP/1.1 201 Created\r\ncontent-length: {}\r\n\r\n{heard}",
                heard.len()
            )
            .expect("an answer");
        });
        path
    }

    #[test]
    fn a_post_sends_its_json_body_with_its_length_on_the_socket() {
        let socket = stub("post");
        let body = serde_json::json!({"workspace": "web", "prompt": "fix it — now"});

        let said = post(&socket, "/api/delegated/threads", &body).expect("a 201");

        let heard: Value = serde_json::from_str(&said).expect("JSON");
        let head = heard["head"].as_str().expect("a head");
        assert!(
            head.starts_with("POST /api/delegated/threads HTTP/1.1\r\n"),
            "{head}"
        );
        assert!(
            head.contains("Content-Type: application/json\r\n"),
            "{head}"
        );
        assert_eq!(
            heard["body"],
            body.to_string(),
            "a body in bytes, not characters"
        );
    }

    #[test]
    fn a_read_only_session_prints_its_token_and_where_to_save_it() {
        let body = r#"{"token":"s3cr3t","session":{"id":"cd34","ends":1765411200}}"#;

        let out = read_only(body).expect("a session");

        assert_eq!(
            out,
            "s3cr3t\nSave it on the laptop as ~/.config/yantra/walk-session with mode 600. \
             It shows once, reads only and ends on 2025-12-11."
        );
        assert!(read_only(r#"{"session":{}}"#).is_err(), "no token");
    }
}
