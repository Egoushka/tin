//! Holding calls for an approvals tap. A held call becomes a ticket and an item on the approvals server
//! (`PUT /items/{id}`); the server signs the decision and POSTs it back to `/approvals/decision`, and the call runs only
//! after a valid `run`. A ticket runs at most once; one nobody decides is withdrawn when its time is up.

use hmac::{Hmac, KeyInit, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The approvals server, as tin uses it.
pub trait Approver: Send + Sync {
    /// Creates the item (`PUT /items/{id}`).
    fn put(&self, id: &str, item: &Value) -> Result<(), String>;
    /// Withdraws it (`DELETE /items/{id}`).
    fn delete(&self, id: &str) -> Result<(), String>;
    /// Whether the server can be reached at all, for the doctor. The reason never names the host.
    fn probe(&self) -> Result<(), String> {
        Ok(())
    }
}

/// `PUT`/`DELETE` over plain HTTP/1.1 (the tailnet is the encryption; tin carries no TLS stack).
pub struct HttpApprover {
    host: String,
    base: String,
    token: String,
}

const HTTP_TIMEOUT: Duration = Duration::from_secs(10);

impl HttpApprover {
    pub fn new(url: &str, token: &str) -> Result<Self, String> {
        let rest = url.strip_prefix("http://").ok_or_else(|| format!("approvals url {url}: only http:// is supported (use the tailnet address)"))?;
        let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).unwrap_or((rest, "/".into()));
        let host = if host.contains(':') { host.to_string() } else { format!("{host}:80") };
        Ok(Self { host, base: path.trim_end_matches('/').to_string(), token: token.trim().to_string() })
    }

    /// Tries every address the host resolves to (a name can give `::1` first and listen only on IPv4), each with a timeout.
    fn connect(&self) -> Result<TcpStream, String> {
        let addrs = self.host.to_socket_addrs().map_err(|e| format!("address does not resolve: {e}"))?;
        let mut last = "address does not resolve".to_string();
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, HTTP_TIMEOUT) {
                Ok(s) => return Ok(s),
                Err(e) => last = e.to_string(),
            }
        }
        Err(last)
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String), String> {
        let mut s = self.connect().map_err(|e| format!("connect {}: {e}", self.host))?;
        s.set_read_timeout(Some(HTTP_TIMEOUT)).ok();
        s.set_write_timeout(Some(HTTP_TIMEOUT)).ok();
        let body = body.unwrap_or("");
        let head = format!(
            "{method} {}{path} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.base,
            self.host,
            self.token,
            body.len()
        );
        s.write_all(head.as_bytes()).and_then(|_| s.write_all(body.as_bytes())).map_err(|e| format!("write: {e}"))?;
        let mut buf = Vec::new();
        s.read_to_end(&mut buf).map_err(|e| format!("read: {e}"))?;
        let text = String::from_utf8_lossy(&buf);
        let code = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("approvals: no HTTP status in the answer")?;
        let body = text.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default();
        Ok((code, body))
    }
}

impl Approver for HttpApprover {
    fn put(&self, id: &str, item: &Value) -> Result<(), String> {
        match self.request("PUT", &format!("/items/{id}"), Some(&item.to_string()))? {
            (200 | 201, _) => Ok(()),
            (code, body) => Err(format!("approvals answered {code}: {}", body.chars().take(300).collect::<String>())),
        }
    }

    /// The approvals contract has no read endpoint (only `PUT` and `DELETE` on `/items/{id}`), and a probe must not
    /// create or remove an item, so this is a TCP connect to the server's host and port.
    fn probe(&self) -> Result<(), String> {
        self.connect().map(drop).map_err(|e| format!("cannot connect: {e}"))
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        match self.request("DELETE", &format!("/items/{id}"), None)? {
            (200 | 204 | 404 | 409, _) => Ok(()),
            (code, body) => Err(format!("approvals answered {code}: {}", body.chars().take(300).collect::<String>())),
        }
    }
}

pub struct GateConfig {
    /// The approvals source; ticket ids start with `<source>:`.
    pub source: String,
    /// The item's callback URL (the policy's `callback` + `decision`).
    pub callback: String,
    /// How long one call blocks for a decision before it answers "pending".
    pub wait: Duration,
    /// How long a ticket can be decided; after that the item is withdrawn.
    pub ttl: Duration,
}

/// Undecided tickets allowed at once, so a looping client cannot flood the phone with pushes. A starting value.
pub const MAX_PENDING: usize = 10;

#[derive(Debug, Clone)]
enum State {
    Pending,
    Approved,
    Denied(String),
    Running,
    Done(Value),
    Expired,
}

struct Ticket {
    tool: String,
    args: Value,
    /// `call_hash` of tool and args, so a repeat of a pending call finds its ticket.
    call: String,
    state: State,
    expires: Instant,
}

/// What `hold` returns: the ticket, and whether it was already pending for the same call.
#[derive(Debug, Clone, PartialEq)]
pub struct Held {
    pub ticket: String,
    pub existing: bool,
}

/// What a wait ends with.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Approved and claimed by this caller: run it, then `finish`.
    Run { tool: String, args: Value },
    Denied(String),
    /// No decision within the wait; the ticket stays open.
    Pending,
    Expired,
    /// Approved and being run by another caller.
    Running,
    /// Already ran: the stored result.
    Done(Value),
    Unknown,
}

/// The shortest approvals key tin accepts: a 32-byte HMAC-SHA256 key, what approvals' own `randomBytes(32)` gives.
pub const MIN_KEY_LEN: usize = 32;

/// Checks the (already trimmed) contents of `key_file` before a gate is built; never echoes the key.
/// Lives here, called from `main`, so `Gate::new` stays usable with short keys in tests.
pub fn check_key(key: &str, path: &str) -> Result<(), String> {
    if key.len() < MIN_KEY_LEN {
        return Err(format!("{path}: approvals key is {} bytes after trimming, need at least {MIN_KEY_LEN}", key.len()));
    }
    Ok(())
}

/// Turns the (already trimmed) contents of `key_file` into the HMAC key bytes. With `key_hex`, hex text
/// is decoded to raw bytes (the per-source key approvals derives with HKDF); otherwise the text is the key.
/// Never echoes the key.
pub fn decode_key(key: &str, path: &str, key_hex: bool) -> Result<Vec<u8>, String> {
    if !key_hex {
        check_key(key, path)?;
        return Ok(key.as_bytes().to_vec());
    }
    if !key.len().is_multiple_of(2) || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{path}: approvals key is not valid hex"));
    }
    let nib = |b: u8| match b {
        b'0'..=b'9' => b - b'0',
        b'a'..=b'f' => b - b'a' + 10,
        _ => b - b'A' + 10,
    };
    let out: Vec<u8> = key.as_bytes().as_chunks::<2>().0.iter().map(|p| (nib(p[0]) << 4) | nib(p[1])).collect();
    if out.len() < MIN_KEY_LEN {
        return Err(format!("{path}: approvals key is {} bytes after hex decoding, need at least {MIN_KEY_LEN}", out.len()));
    }
    Ok(out)
}

/// What the `[approvals]` table gives: a working gate, or the reason there is none. A short or unreadable key
/// turns the gate off rather than stopping tin: reads keep working and writes are refused, as with no table.
pub enum Built {
    On(Gate),
    Off(String),
}

/// Builds the gate from the policy's `[approvals]` table; the token and key are read from their files. A bad
/// token or URL is an error (tin does not start); a short or unreadable key gives `Built::Off` with the reason,
/// which names the file and the length, never the key.
pub fn build(a: &crate::policy::Approvals) -> Result<Built, String> {
    let read = |path: &str| std::fs::read_to_string(path).map(|s| s.trim().to_string()).map_err(|e| format!("{path}: {e}"));
    let approver = HttpApprover::new(&a.url, &read(&a.token_file)?)?;
    let cfg = GateConfig {
        source: a.source.clone(),
        callback: format!("{}decision", a.callback),
        wait: Duration::from_secs(a.wait_secs),
        ttl: Duration::from_secs(a.ttl_secs),
    };
    let key = match read(&a.key_file).and_then(|k| decode_key(&k, &a.key_file, a.key_hex)) {
        Ok(k) => k,
        Err(reason) => return Ok(Built::Off(reason)),
    };
    Ok(Built::On(Gate::new(Box::new(approver), &key, cfg)))
}

pub struct Gate {
    approver: Box<dyn Approver>,
    key: Vec<u8>,
    cfg: GateConfig,
    tickets: Mutex<HashMap<String, Ticket>>,
    changed: Condvar,
}

impl Gate {
    pub fn new(approver: Box<dyn Approver>, key: &[u8], cfg: GateConfig) -> Self {
        Self { approver, key: key.to_vec(), cfg, tickets: Mutex::new(HashMap::new()), changed: Condvar::new() }
    }

    /// Whether the approvals server answers a connection (see `Approver::probe`).
    pub fn probe(&self) -> Result<(), String> {
        self.approver.probe()
    }

    /// Opens a ticket and its approvals item, or returns the pending ticket for the same call (same tool and arguments)
    /// with no new item. Nothing runs until a signed `run` arrives.
    pub fn hold(&self, tool: &str, args: &Value, title: &str, summary: &str) -> Result<Held, String> {
        self.sweep();
        let call = call_hash(tool, args);
        let id = format!("{}:{}-{}", self.cfg.source, unix_ms(), random_hex());
        {
            // One lock for the lookup and the insert, so two identical calls cannot both open a ticket. The ticket
            // exists before the item does, so a decision that comes back fast finds it.
            let mut tickets = self.tickets.lock().unwrap();
            if let Some((found, _)) = tickets.iter().find(|(_, t)| t.call == call && matches!(t.state, State::Pending)) {
                return Ok(Held { ticket: found.clone(), existing: true });
            }
            let pending = tickets.values().filter(|t| matches!(t.state, State::Pending)).count();
            if pending >= MAX_PENDING {
                return Err(format!("{pending} approvals are already waiting on the phone; decide those first"));
            }
            tickets.insert(
                id.clone(),
                Ticket { tool: tool.to_string(), args: args.clone(), call, state: State::Pending, expires: Instant::now() + self.cfg.ttl },
            );
        }
        let expires_at = rfc3339(SystemTime::now() + self.cfg.ttl);
        let item = json!({
            "source": self.cfg.source,
            "id": id,
            "kind": "decision",
            "priority": 5,
            "title": clip(title, 200),
            "summary": clip(summary, 300),
            "body": { "tool": tool, "arguments": args },
            "editable": [],
            "actions": [
                { "id": "run", "label": "Run on phone", "style": "primary" },
                { "id": "deny", "label": "Deny", "style": "danger" }
            ],
            "expires_at": expires_at,
            "callback": self.cfg.callback,
        });
        if let Err(e) = self.approver.put(&id, &item) {
            self.tickets.lock().unwrap().remove(&id);
            return Err(e);
        }
        eprintln!("tin: held {tool} as {id}");
        Ok(Held { ticket: id, existing: false })
    }

    /// Blocks up to the configured wait for a decision on `ticket`.
    pub fn wait(&self, ticket: &str) -> Outcome {
        self.sweep();
        let deadline = Instant::now() + self.cfg.wait;
        let mut tickets = self.tickets.lock().unwrap();
        loop {
            let Some(t) = tickets.get_mut(ticket) else { return Outcome::Unknown };
            match &t.state {
                State::Approved => {
                    t.state = State::Running;
                    return Outcome::Run { tool: t.tool.clone(), args: t.args.clone() };
                }
                State::Denied(a) => return Outcome::Denied(a.clone()),
                State::Running => return Outcome::Running,
                State::Done(v) => return Outcome::Done(v.clone()),
                State::Expired => return Outcome::Expired,
                State::Pending => {}
            }
            let now = Instant::now();
            if now >= t.expires {
                drop(tickets);
                self.sweep();
                return Outcome::Expired;
            }
            if now >= deadline {
                return Outcome::Pending;
            }
            let until = deadline.min(t.expires) - now;
            tickets = self.changed.wait_timeout(tickets, until).unwrap().0;
        }
    }

    /// Stores what an approved ticket returned, so a later wait on it gets the same answer instead of a second run.
    pub fn finish(&self, ticket: &str, result: Value) {
        if let Some(t) = self.tickets.lock().unwrap().get_mut(ticket) {
            t.state = State::Done(result);
        }
        self.changed.notify_all();
    }

    /// The callback route: a signed decision from the approvals server. Returns the HTTP status and JSON body.
    pub fn decide(&self, body: &[u8]) -> (u16, Value) {
        self.decide_at(body, SystemTime::now())
    }

    /// `decide` with the clock passed in, so a test can stand on either side of the ttl.
    fn decide_at(&self, body: &[u8], now: SystemTime) -> (u16, Value) {
        let answer = |code: u16, ok: bool, message: &str| (code, json!({ "ok": ok, "message": message }));
        let Ok(d) = serde_json::from_slice::<Value>(body) else { return answer(400, false, "not JSON") };
        let field = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("");
        let (decision, id, action, at, sig) = (field("decision"), field("id"), field("action"), field("at"), field("sig"));
        if decision.is_empty() || id.is_empty() || action.is_empty() || at.is_empty() {
            return answer(400, false, "decision, id, action and at are required");
        }
        if !verify(&self.key, decision, id, action, at, d.get("edited").unwrap_or(&Value::Null), sig) {
            eprintln!("tin: decision for {id} with a bad signature");
            return answer(401, false, "bad signature");
        }
        // The signature covers `at`, so a decision collected long ago cannot be given a fresh stamp.
        match parse_rfc3339(at) {
            Some(stamp) if now.duration_since(stamp).map_or(true, |age| age <= self.cfg.ttl) => {}
            Some(_) => return answer(410, false, "decision is older than the ticket's lifetime"),
            None => return answer(400, false, "at is not a timestamp"),
        }
        self.sweep();
        let mut tickets = self.tickets.lock().unwrap();
        let Some(t) = tickets.get_mut(id) else { return answer(404, false, "no such ticket") };
        if !matches!(t.state, State::Pending) {
            return answer(409, true, "already decided");
        }
        t.state = if action == "run" { State::Approved } else { State::Denied(action.to_string()) };
        drop(tickets);
        self.changed.notify_all();
        eprintln!("tin: {id} decided {action}");
        answer(200, true, if action == "run" { "tin will run it" } else { "tin will not run it" })
    }

    /// Expires undecided tickets past their time (withdrawing their items) and forgets finished ones a ttl later.
    pub fn sweep(&self) {
        let now = Instant::now();
        let mut withdraw = Vec::new();
        {
            let mut tickets = self.tickets.lock().unwrap();
            for (id, t) in tickets.iter_mut() {
                if matches!(t.state, State::Pending) && now >= t.expires {
                    t.state = State::Expired;
                    withdraw.push(id.clone());
                }
            }
            let ttl = self.cfg.ttl;
            tickets.retain(|_, t| matches!(t.state, State::Running) || now < t.expires + ttl);
        }
        if withdraw.is_empty() {
            return;
        }
        self.changed.notify_all();
        for id in withdraw {
            match self.approver.delete(&id) {
                Ok(()) => eprintln!("tin: {id} expired, item withdrawn"),
                Err(e) => eprintln!("tin: {id} expired, withdraw failed: {e}"),
            }
        }
    }
}

/// SHA-256 hex of the tool name and its arguments as JSON (object keys sorted), so the same call has one hash.
fn call_hash(tool: &str, args: &Value) -> String {
    hex(&Sha256::digest(format!("{tool}\0{args}").as_bytes()))
}

/// `h` in the signature: SHA-256 hex of the edited fields as JSON with sorted keys, `""` when nothing was edited.
pub fn edited_hash(edited: &Value) -> String {
    match edited {
        Value::Object(m) if !m.is_empty() => hex(&Sha256::digest(edited.to_string().as_bytes())),
        _ => String::new(),
    }
}

/// `HMAC-SHA256(key, decision|id|action|at|h)` as hex, the approvals server's decision signature.
pub fn sign(key: &[u8], decision: &str, id: &str, action: &str, at: &str, edited: &Value) -> String {
    hex(&mac(key, decision, id, action, at, edited).finalize().into_bytes())
}

pub fn verify(key: &[u8], decision: &str, id: &str, action: &str, at: &str, edited: &Value, sig: &str) -> bool {
    unhex(sig).is_some_and(|s| mac(key, decision, id, action, at, edited).verify_slice(&s).is_ok())
}

fn mac(key: &[u8], decision: &str, id: &str, action: &str, at: &str, edited: &Value) -> Hmac<Sha256> {
    let mut m = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    m.update(format!("{decision}|{id}|{action}|{at}|{}", edited_hash(edited)).as_bytes());
    m
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

fn unix_ms() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

fn random_hex() -> String {
    let mut b = [0u8; 8];
    if std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).is_err() {
        // No urandom: time and a counter still keep ids unique within this process.
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        b = ((unix_ms() as u64) ^ n.rotate_left(32)).to_be_bytes();
    }
    hex(&b)
}

/// `2026-11-01T12:00:00Z` from a system time (UTC, whole seconds).
pub fn rfc3339(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The inverse of `rfc3339`: `2026-11-01T12:00:00Z`, with optional fractional seconds. UTC only.
fn parse_rfc3339(s: &str) -> Option<SystemTime> {
    let b = s.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let part = s.get(r)?;
        part.bytes().all(|c| c.is_ascii_digit()).then(|| part.parse().ok())?
    };
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' || *b.last()? != b'Z' {
        return None;
    }
    let (y, m, d, hh, mm, ss) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    let frac = &s[19..s.len() - 1];
    if !(frac.is_empty() || (frac.starts_with('.') && frac.len() > 1 && frac[1..].bytes().all(|c| c.is_ascii_digit()))) {
        return None;
    }
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = y - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()?;
    let nanos: u32 = if frac.len() > 1 { format!("{:0<9}", &frac[1..frac.len().min(10)]).parse().ok()? } else { 0 };
    Some(UNIX_EPOCH + Duration::new(secs, nanos))
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"0123456789abcdef0123456789abcdef";
    const TTL: Duration = Duration::from_secs(60);

    struct Nobody;
    impl Approver for Nobody {
        fn put(&self, _: &str, _: &Value) -> Result<(), String> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn body(id: &str, at: &str) -> Vec<u8> {
        let sig = sign(KEY, "d1", id, "run", at, &json!({}));
        json!({ "decision": "d1", "id": id, "action": "run", "edited": {}, "at": at, "sig": sig }).to_string().into_bytes()
    }

    /// A gate holding one ticket, and the clock to decide it at: `age` after the stamp `at` was made.
    fn decide_aged(age: Duration) -> u16 {
        let cfg = GateConfig { source: "tin".into(), callback: "/cb".into(), wait: Duration::from_millis(10), ttl: TTL };
        let gate = Gate::new(Box::new(Nobody), KEY, cfg);
        let id = gate.hold("t", &json!({}), "t", "s").unwrap().ticket;
        let stamped = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        gate.decide_at(&body(&id, &format!("{}.250Z", &rfc3339(stamped)[..19])), stamped + Duration::from_millis(250) + age).0
    }

    #[test]
    fn a_decision_exactly_one_ttl_old_still_runs() {
        assert_eq!(decide_aged(TTL), 200);
    }

    #[test]
    fn a_decision_older_than_the_ttl_is_refused() {
        assert_eq!(decide_aged(TTL + Duration::from_millis(1)), 410);
    }

    #[test]
    fn a_fresh_decision_runs() {
        assert_eq!(decide_aged(Duration::ZERO), 200);
    }

    #[test]
    fn a_stale_refusal_leaves_the_ticket_pending() {
        let cfg = GateConfig { source: "tin".into(), callback: "/cb".into(), wait: Duration::from_millis(10), ttl: TTL };
        let gate = Gate::new(Box::new(Nobody), KEY, cfg);
        let id = gate.hold("t", &json!({}), "t", "s").unwrap().ticket;
        let at = "2026-11-01T12:00:00.000Z";
        assert_eq!(gate.decide(&body(&id, at)).0, 410);
        assert_eq!(gate.decide_at(&body(&id, at), parse_rfc3339(at).unwrap()).0, 200);
    }

    #[test]
    fn an_unparseable_at_is_refused() {
        let cfg = GateConfig { source: "tin".into(), callback: "/cb".into(), wait: Duration::from_millis(10), ttl: TTL };
        let gate = Gate::new(Box::new(Nobody), KEY, cfg);
        let id = gate.hold("t", &json!({}), "t", "s").unwrap().ticket;
        assert_eq!(gate.decide(&body(&id, "yesterday")).0, 400);
    }

    #[test]
    fn a_hex_key_file_verifies_raw_key_decisions() {
        let text = hex(KEY);
        let decoded = decode_key(&text, "/k", true).unwrap();
        assert_eq!(decoded, KEY);
        let sig = sign(KEY, "d1", "tin:1", "run", "2026-11-01T12:00:00.000Z", &json!({}));
        assert!(verify(&decoded, "d1", "tin:1", "run", "2026-11-01T12:00:00.000Z", &json!({}), &sig));
        assert_eq!(decode_key(&text, "/k", false).unwrap(), text.as_bytes());
    }

    #[test]
    fn a_bad_hex_key_is_refused_without_echoing_it() {
        let odd = decode_key("abc", "/k", true).unwrap_err();
        assert!(odd.contains("/k") && odd.contains("hex"), "{odd}");
        let short = decode_key(&"ab".repeat(31), "/k", true).unwrap_err();
        assert!(short.contains("/k") && short.contains("31 bytes"), "{short}");
        let garbage = "z".repeat(64);
        let err = decode_key(&garbage, "/k", true).unwrap_err();
        assert!(err.contains("/k") && !err.contains(&garbage), "{err}");
    }

    #[test]
    fn parse_is_the_inverse_of_rfc3339() {
        for secs in [0, 951_782_400, 1_762_000_000, 1_800_000_000] {
            let t = UNIX_EPOCH + Duration::from_secs(secs);
            assert_eq!(parse_rfc3339(&rfc3339(t)), Some(t));
        }
        assert_eq!(parse_rfc3339("2026-11-01T12:00:00.5Z"), parse_rfc3339("2026-11-01T12:00:00Z").map(|t| t + Duration::from_millis(500)));
        assert_eq!(parse_rfc3339("2026-11-01T12:00:00+02:00"), None);
    }
}
