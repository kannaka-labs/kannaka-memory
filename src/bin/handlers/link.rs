//! `kannaka link new|show|off|ask`: let one outside service recall from this
//! node's memory, sealed end to end (`kannaka_memory::link`,
//! `docs/link-protocol.md`). Never loads the HRM: `swarm serve` does the
//! answering, and picks the secret up when it starts.

use kannaka_memory::link;
use std::path::PathBuf;
use std::process;
use std::time::Duration;

const USAGE: &str = "Usage: kannaka link <new [--replace] | show | off | ask <code> <query> [--top-k N] [--timeout SECS] [--nats-url URL]>
  new    make a link secret and print the link code to hand to one service
  show   print the link code again
  off    delete the secret: the link stops working once `swarm serve` restarts
  ask    recall from a linked node, as the service holding the code would";

pub(crate) fn key_path() -> PathBuf {
    kannaka_memory::config::KannakaConfig::data_dir().join("link.key")
}

/// The link secret on this node, if there is one and it is well formed.
pub(crate) fn load_secret() -> Option<[u8; link::SECRET_LEN]> {
    link::parse_secret(&std::fs::read_to_string(key_path()).ok()?)
}

fn write_secret(secret: &[u8; link::SECRET_LEN]) -> std::io::Result<()> {
    let path = key_path();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
        f.write_all(link::secret_text(secret).as_bytes())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&path, link::secret_text(secret))
    }
}

fn print_code(agent_id: &str, secret: &[u8; link::SECRET_LEN]) {
    println!("{}", link::code(agent_id, secret));
    eprintln!(
        "\nThis is the link code for this node ({agent_id}). Whoever holds it can ask this\n\
         node's memory questions and read what it recalls, and nothing else: it cannot\n\
         write, and it cannot read other nodes. Give it to one service you trust, as you\n\
         would a password. `kannaka swarm serve` answers link requests while it runs;\n\
         restart it after `link new` or `link off`. `kannaka link off` ends the link."
    );
}

pub(crate) fn handle_link(cfg: &kannaka_memory::config::KannakaConfig, args: &[String]) {
    let agent_id = cfg.agent.id.clone();
    match args.get(1).map(String::as_str) {
        Some("new") => {
            if !link::valid_agent_id(&agent_id) {
                eprintln!("link new: this node's agent id ({}) cannot be used in a link; it must be letters, digits, - or _", kannaka_memory::sanitize_display(&agent_id));
                process::exit(1);
            }
            if key_path().exists() && !args.iter().any(|a| a == "--replace") {
                eprintln!("link new: this node already has a link. `kannaka link show` prints its code; `kannaka link new --replace` makes a new one and ends the old.");
                process::exit(1);
            }
            let mut secret = [0u8; link::SECRET_LEN];
            rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut secret);
            if let Err(e) = write_secret(&secret) {
                eprintln!("link new: could not write {}: {e}", key_path().display());
                process::exit(1);
            }
            print_code(&agent_id, &secret);
        }
        Some("show") => match load_secret() {
            Some(secret) => print_code(&agent_id, &secret),
            None => {
                eprintln!("link show: this node has no link. `kannaka link new` makes one.");
                process::exit(1);
            }
        },
        Some("off") => match std::fs::remove_file(key_path()) {
            Ok(()) => eprintln!("The link secret is deleted. Restart `kannaka swarm serve` to stop answering the old one."),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => eprintln!("This node has no link."),
            Err(e) => {
                eprintln!("link off: could not delete {}: {e}", key_path().display());
                process::exit(1);
            }
        },
        Some("ask") => ask(cfg, &args[2..]),
        _ => {
            eprintln!("{USAGE}");
            process::exit(1);
        }
    }
}

fn ask(cfg: &kannaka_memory::config::KannakaConfig, args: &[String]) {
    let mut top_k = 6u8;
    let mut timeout = 8u64;
    let mut nats_url = cfg.swarm.nats_url.clone();
    let mut words: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let value = |name: &str| -> &str {
            args.get(i + 1).map(String::as_str).unwrap_or_else(|| {
                eprintln!("link ask: {name} needs a value\n{USAGE}");
                process::exit(1);
            })
        };
        match args[i].as_str() {
            "--top-k" => {
                top_k = value("--top-k").parse().unwrap_or(0);
                i += 2;
            }
            "--timeout" => {
                timeout = value("--timeout").parse().unwrap_or(8);
                i += 2;
            }
            "--nats-url" => {
                nats_url = value("--nats-url").to_string();
                i += 2;
            }
            w => {
                words.push(w);
                i += 1;
            }
        }
    }
    let Some((code, query)) = words.split_first().map(|(c, q)| (*c, q.join(" "))) else {
        eprintln!("{USAGE}");
        process::exit(1);
    };
    let Some((agent_id, secret)) = link::parse_code(code) else {
        eprintln!("link ask: that is not a link code");
        process::exit(1);
    };
    let keys = link::Keys::derive(&secret);
    let mut nonce = [0u8; link::NONCE_LEN];
    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut nonce);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let Some(frame) = link::seal_request(&keys, now, &nonce, top_k, &query) else {
        eprintln!("link ask: the question must be 1 to {} bytes and --top-k 1 to {}", link::MAX_QUERY, link::MAX_TOP_K);
        process::exit(1);
    };
    let transport = match kannaka_memory::nats::SwarmTransport::connect_request_only(&nats_url) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("link ask: NATS connect failed: {e}");
            process::exit(1);
        }
    };
    let reply = match transport.request_one(&link::subject(&agent_id), &frame, Duration::from_secs(timeout)) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("link ask: no reply within {timeout}s ({e}). The node may be off, not serving, or not linked with this code.");
            process::exit(2);
        }
    };
    match link::open_reply(&keys, &reply, &nonce) {
        Ok(r) if r.status == link::STATUS_OK => {
            let rows: Vec<serde_json::Value> = r
                .hits
                .iter()
                .map(|h| serde_json::json!({ "content": h.text, "similarity": f64::from(h.score) / 1000.0, "age_hours": h.age_hours }))
                .collect();
            println!("{}", serde_json::Value::Array(rows));
        }
        Ok(_) => {
            eprintln!("link ask: the node could not answer");
            process::exit(3);
        }
        Err(why) => {
            eprintln!("link ask: the reply was refused ({why:?})");
            process::exit(3);
        }
    }
}
