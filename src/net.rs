use crate::Window;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use reqwest::{StatusCode, blocking::Client, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
    thread,
    time::{Duration, SystemTime},
};

pub fn client() -> Result<Client> {
    Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(40))
        .redirect(Policy::none())
        .user_agent("bilberry-daily-report/0.1")
        .build()
        .map_err(|_| anyhow::anyhow!("cannot initialize HTTPS client"))
}
pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().context("missing state parent")?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().unwrap().to_string_lossy(),
        std::process::id()
    ));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}
pub fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    atomic(path, &serde_json::to_vec_pretty(value)?)
}
fn response_json(mut response: reqwest::blocking::Response) -> Result<Value> {
    const MAX: u64 = 20 * 1024 * 1024;
    ensure!(
        response.content_length().is_none_or(|n| n <= MAX),
        "response exceeds size limit"
    );
    let mut bytes = Vec::new();
    response
        .by_ref()
        .take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow::anyhow!("response body unavailable"))?;
    ensure!(bytes.len() as u64 <= MAX, "response exceeds size limit");
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("response JSON invalid"))
}
pub fn retry_seconds(value: Option<&str>, now: SystemTime) -> Option<u64> {
    let v = value?.trim();
    v.parse().ok().or_else(|| {
        httpdate::parse_http_date(v)
            .ok()
            .map(|at| at.duration_since(now).unwrap_or_default().as_secs())
    })
}
fn cooldown(path: &Path) -> Result<i64> {
    if !path.exists() {
        return Ok(0);
    }
    let v: Value = serde_json::from_slice(&fs::read(path)?)?;
    v["not_before"]
        .as_i64()
        .context("invalid stored retry deadline")
}
pub struct Api {
    client: Client,
    base: String,
    pub requests: usize,
}
impl Api {
    pub fn public() -> Result<Self> {
        Ok(Self {
            client: client()?,
            base: "https://data-api.polymarket.com".into(),
            requests: 0,
        })
    }
    #[cfg(test)]
    pub fn local(base: String) -> Result<Self> {
        Ok(Self {
            client: client()?,
            base,
            requests: 0,
        })
    }
    pub fn get(&mut self, path: &str, query: &[(&str, String)], state: &Path) -> Result<Value> {
        let wait_path = state.join("read-cooldown.json");
        for attempt in 0..5_u32 {
            let now = Utc::now().timestamp();
            let remaining = cooldown(&wait_path)?.saturating_sub(now).max(0) as u64;
            ensure!(
                remaining <= 60,
                "public API deferred until stored retry deadline"
            );
            if remaining > 0 {
                thread::sleep(Duration::from_secs(remaining));
            }
            self.requests += 1;
            let response = self
                .client
                .get(format!("{}{}", self.base, path))
                .query(query)
                .send();
            match response {
                Ok(r) if r.status().is_success() => {
                    return response_json(r);
                }
                Ok(r)
                    if r.status() == StatusCode::TOO_MANY_REQUESTS
                        || r.status().is_server_error() =>
                {
                    let delay = retry_seconds(
                        r.headers().get("retry-after").and_then(|v| v.to_str().ok()),
                        SystemTime::now(),
                    )
                    .unwrap_or(3 * (1 << attempt));
                    let deadline = Utc::now()
                        .timestamp()
                        .saturating_add(i64::try_from(delay).unwrap_or(i64::MAX));
                    write_json(&wait_path, &json!({"not_before":deadline}))?;
                    ensure!(attempt < 4, "public API retry budget exhausted");
                }
                Ok(r) => anyhow::bail!(
                    "public API rejected request (status {})",
                    r.status().as_u16()
                ),
                Err(_) => {
                    ensure!(attempt < 4, "public API connection unavailable");
                    thread::sleep(Duration::from_secs(3 * (1 << attempt)));
                }
            }
        }
        anyhow::bail!("public API unavailable")
    }
    pub fn activity(
        &mut self,
        wallet: &str,
        w: &Window,
        state: &Path,
    ) -> Result<(Vec<Value>, usize)> {
        let mut rows = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = BTreeSet::new();
        for page in 1..=100 {
            let mut query = vec![
                ("user", wallet.into()),
                ("limit", "1000".into()),
                ("start", w.start.to_string()),
                ("end", (w.end_exclusive - 1).to_string()),
                ("sort_direction", "ASC".into()),
                ("exclude_deposits_withdrawals", "false".into()),
            ];
            if let Some(ref c) = cursor {
                query.push(("cursor", c.clone()));
            }
            let v = self.get("/v2/activity", &query, state)?;
            let current = v["data"].as_array().context("missing activity page")?;
            let more = v["pagination"]["has_more"]
                .as_bool()
                .context("missing pagination status")?;
            let next = v["pagination"]["next_cursor"]
                .as_str()
                .filter(|s| !s.is_empty());
            ensure!(more == next.is_some(), "inconsistent activity pagination");
            ensure!(
                !current.is_empty() || !more,
                "empty non-final activity page"
            );
            rows.extend(current.iter().cloned());
            if !more {
                return Ok((rows, page));
            }
            let next = next.unwrap().to_string();
            ensure!(seen.insert(next.clone()), "repeated activity cursor");
            cursor = Some(next);
            thread::sleep(Duration::from_millis(250));
        }
        anyhow::bail!("activity page cap reached; refusing partial report")
    }
}

#[derive(Deserialize)]
pub struct Telegram {
    pub bot_token: String,
    pub chat_id: String,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Delivery {
    pub state: String,
    pub attempted_at: i64,
    pub message_id: Option<i64>,
    pub not_before: i64,
}
pub fn read_delivery(path: &Path) -> Result<Option<Delivery>> {
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(serde_json::from_slice(&fs::read(path)?)?))
}
pub fn sent(path: &Path) -> Result<bool> {
    Ok(read_delivery(path)?.is_some_and(|d| d.state == "sent"))
}
pub fn send_once(tg: &Telegram, message: &str, path: &Path) -> Result<()> {
    ensure!(
        tg.bot_token
            .split_once(':')
            .is_some_and(|(id, key)| !id.is_empty()
                && !key.is_empty()
                && id.bytes().all(|b| b.is_ascii_digit())
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')),
        "invalid bot credential format"
    );
    ensure!(
        !tg.chat_id.is_empty()
            && tg
                .chat_id
                .trim_start_matches('-')
                .bytes()
                .all(|b| b.is_ascii_digit()),
        "invalid Telegram recipient"
    );
    send_at(
        &client()?,
        &format!("https://api.telegram.org/bot{}/sendMessage", tg.bot_token),
        &tg.chat_id,
        message,
        path,
    )
}
fn send_at(client: &Client, url: &str, chat: &str, message: &str, path: &Path) -> Result<()> {
    ensure!(
        message.chars().count() <= 4096,
        "report exceeds Telegram message limit"
    );
    if let Some(d) = read_delivery(path)? {
        if d.state == "sent" {
            return Ok(());
        }
        ensure!(
            !matches!(d.state.as_str(), "pending" | "unknown"),
            "delivery outcome unknown; automatic resend disabled"
        );
        ensure!(
            Utc::now().timestamp() >= d.not_before,
            "Telegram retry deadline pending"
        );
    }
    let mut delivery = Delivery {
        state: "pending".into(),
        attempted_at: Utc::now().timestamp(),
        message_id: None,
        not_before: 0,
    };
    write_json(path, &delivery)?;
    let result = client
        .post(url)
        .json(&json!({"chat_id":chat,"text":message,
        "link_preview_options":{"is_disabled":true}}))
        .send();
    let response = match result {
        Ok(v) => v,
        Err(_) => {
            delivery.state = "unknown".into();
            write_json(path, &delivery)?;
            anyhow::bail!("Telegram delivery outcome unknown; inspect before retrying");
        }
    };
    let status = response.status();
    let retry = retry_seconds(
        response
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        SystemTime::now(),
    );
    let body = response_json(response);
    if let Ok(ref body) = body {
        if status.is_success()
            && body["ok"] == true
            && body["result"]["message_id"].as_i64().is_some_and(|n| n > 0)
        {
            delivery.state = "sent".into();
            delivery.message_id = body["result"]["message_id"].as_i64();
            write_json(path, &delivery)?;
            return Ok(());
        }
    }
    if status == StatusCode::TOO_MANY_REQUESTS
        || body
            .as_ref()
            .is_ok_and(|v| v["ok"] == false && v["error_code"] == 429)
    {
        let delay = body
            .as_ref()
            .ok()
            .and_then(|v| v["parameters"]["retry_after"].as_u64())
            .or(retry)
            .unwrap_or(60);
        delivery.state = "deferred".into();
        delivery.not_before = delivery
            .attempted_at
            .saturating_add(i64::try_from(delay).unwrap_or(i64::MAX));
    } else if status.is_client_error()
        || body.as_ref().is_ok_and(|v| {
            v["ok"] == false
                && v["error_code"]
                    .as_u64()
                    .is_some_and(|n| (400..500).contains(&n))
        })
    {
        delivery.state = "rejected".into();
    } else {
        delivery.state = "unknown".into();
    }
    write_json(path, &delivery)?;
    anyhow::bail!(
        "Telegram report not confirmed (status {}); receipt saved",
        status.as_u16()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;
    use std::{
        net::TcpListener,
        sync::atomic::{AtomicU64, Ordering},
    };
    static SEQ: AtomicU64 = AtomicU64::new(0);
    fn temp() -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!(
            "bilberry-report-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        p
    }
    fn server(
        responses: Vec<(u16, &'static str, &'static str)>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for (status, extra, body) in responses {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut bytes = Vec::new();
                let mut buf = [0; 4096];
                loop {
                    let n = s.read(&mut buf).unwrap();
                    if n == 0 {
                        break;
                    }
                    bytes.extend_from_slice(&buf[..n]);
                    if let Some(pos) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                        let h = String::from_utf8_lossy(&bytes[..pos]);
                        let len = h
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .and_then(|x| x.parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if bytes.len() >= pos + 4 + len {
                            break;
                        }
                    }
                }
                requests.push(String::from_utf8_lossy(&bytes).to_string());
                write!(s,"HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n{body}",body.len()).unwrap();
            }
            requests
        });
        (url, handle)
    }
    #[test]
    fn retry_after_supports_seconds_and_http_dates() {
        assert_eq!(retry_seconds(Some("180"), UNIX_EPOCH), Some(180));
        assert_eq!(
            retry_seconds(Some("Thu, 01 Jan 1970 00:01:00 GMT"), UNIX_EPOCH),
            Some(60)
        );
        assert_eq!(retry_seconds(Some("invalid"), UNIX_EPOCH), None);
    }
    #[test]
    fn server_rate_limit_survives_process_restart() {
        let (url, h) = server(vec![(429, "Retry-After: 600\r\n", "{}")]);
        let state = temp();
        let mut api = Api::local(url.clone()).unwrap();
        assert!(api.get("/test", &[], &state).is_err());
        assert_eq!(api.requests, 1);
        let mut restarted = Api::local(url).unwrap();
        assert!(restarted.get("/test", &[], &state).is_err());
        assert_eq!(restarted.requests, 0);
        assert_eq!(h.join().unwrap().len(), 1);
        fs::remove_dir_all(state).unwrap();
    }
    #[test]
    fn zero_delay_rate_limit_retries_get_then_succeeds() {
        let (url, h) = server(vec![
            (429, "Retry-After: 0\r\n", "{}"),
            (200, "", "{\"data\":[]}"),
        ]);
        let state = temp();
        let mut api = Api::local(url).unwrap();
        assert!(api.get("/test", &[], &state).is_ok());
        assert_eq!(h.join().unwrap().len(), 2);
        fs::remove_dir_all(state).unwrap();
    }
    #[test]
    fn inconsistent_pagination_never_yields_partial_rows() {
        let (url, h) = server(vec![(
            200,
            "",
            "{\"data\":[{}],\"pagination\":{\"has_more\":true,\"next_cursor\":null}}",
        )]);
        let state = temp();
        let mut api = Api::local(url).unwrap();
        assert!(
            api.activity("synthetic", &crate::window("2026-09-20").unwrap(), &state)
                .is_err()
        );
        h.join().unwrap();
        fs::remove_dir_all(state).unwrap();
    }
    #[test]
    fn confirmed_send_is_not_repeated() {
        let (url, h) = server(vec![(
            200,
            "",
            "{\"ok\":true,\"result\":{\"message_id\":42}}",
        )]);
        let state = temp();
        let path = state.join("delivery.json");
        send_at(&client().unwrap(), &url, "123", "synthetic report", &path).unwrap();
        send_at(&client().unwrap(), &url, "123", "synthetic report", &path).unwrap();
        assert!(sent(&path).unwrap());
        assert_eq!(h.join().unwrap().len(), 1);
        fs::remove_dir_all(state).unwrap();
    }
    #[test]
    fn ambiguous_delivery_and_pending_crash_are_not_retried() {
        let (url, h) = server(vec![(500, "", "{\"secret\":\"never log response\"}")]);
        let state = temp();
        let path = state.join("delivery.json");
        let error = send_at(&client().unwrap(), &url, "123", "report", &path).unwrap_err();
        assert!(!error.to_string().contains("secret"));
        assert!(send_at(&client().unwrap(), &url, "123", "report", &path).is_err());
        assert_eq!(h.join().unwrap().len(), 1);
        let mut d = read_delivery(&path).unwrap().unwrap();
        d.state = "pending".into();
        write_json(&path, &d).unwrap();
        assert!(send_at(&client().unwrap(), &url, "123", "report", &path).is_err());
        fs::remove_dir_all(state).unwrap();
    }
    #[test]
    fn telegram_rate_limit_has_durable_deadline() {
        let (url, h) = server(vec![(
            429,
            "",
            "{\"ok\":false,\"error_code\":429,\"parameters\":{\"retry_after\":3600}}",
        )]);
        let state = temp();
        let path = state.join("delivery.json");
        assert!(send_at(&client().unwrap(), &url, "123", "report", &path).is_err());
        assert!(send_at(&client().unwrap(), &url, "123", "report", &path).is_err());
        assert!(read_delivery(&path).unwrap().unwrap().not_before > Utc::now().timestamp() + 3500);
        assert_eq!(h.join().unwrap().len(), 1);
        fs::remove_dir_all(state).unwrap();
    }
}
