//! `matterforge serve`: the server mode of the web IDE. It keeps the devices' sources and keys, builds their firmware and
//! sends it over Matter. The page edits, shows, and flashes over USB, which only a browser can.
//!
//! Whoever can use the API controls the devices. So it listens on the loopback interface only, answers only to loopback
//! names (a foreign name that resolves to 127.0.0.1 is an attack), only to pages it served itself, and needs a token.

use std::collections::HashMap;
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use anyhow::{anyhow, Context, Result};
use clap::Args;
use mf_matter::{Fabric, Node, NodeId, PushId, PushState};
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::builds::{Builds, Receiver};
use crate::projects::{HomeAssistantBoard, Projects};
use crate::sdks::Sdks;

const MAX_BODY: u64 = 1 << 20;
const TOKEN_FILE: &str = "serve-token";
const DEFAULT_WEB: &str = "packages/web/dist";

#[derive(Args)]
pub struct ServeArgs {
    #[arg(long, default_value_t = 4180)]
    port: u16,
    /// The built web IDE (default: ./packages/web/dist, from `node packages/web/build.ts`).
    #[arg(long)]
    web: Option<PathBuf>,
    /// Where the keys of the fabric are kept (default: $MATTERFORGE_HOME/fabric or ~/.matterforge/fabric).
    #[arg(long)]
    fabric_dir: Option<PathBuf>,
    /// The devices: one folder with a device.ts each (default: the current directory).
    #[arg(long, default_value = ".")]
    projects: PathBuf,
    /// The firmware SDKs to download, with their SHA-256 (default: use those in ~/.matterforge/sdk and ./dist/sdks).
    #[arg(long)]
    sdks: Option<PathBuf>,
    /// GNU ld for riscv32-esp-elf, made by scripts/build-ld.sh (default: $MATTERFORGE_LD, then
    /// ~/.matterforge/bin/riscv32-esp-elf-ld).
    #[arg(long)]
    ld: Option<PathBuf>,
    /// The directory with the sdk and drivers packages that device.ts imports (default: that of the web IDE, then
    /// what is above the devices).
    #[arg(long)]
    packages: Option<PathBuf>,
    /// For what can be made again: SDKs and builds (default: ~/.matterforge/cache).
    #[arg(long)]
    cache: Option<PathBuf>,
    /// Home Assistant has the boards on its Matter fabric, and sends them what is built here. Boards that are flashed do not
    /// join ours, which is only used if it has devices from before.
    #[arg(long)]
    home_assistant: bool,
    /// Stop when standard input closes, so that the server never outlives the program that started it.
    #[arg(long)]
    exit_with_stdin: bool,
}

pub fn run(args: ServeArgs) -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off")).init();
    let dir = match args.fabric_dir {
        Some(dir) => dir,
        None => crate::fabric::default_dir()?,
    };
    let web = match args.web {
        Some(web) if !web.join("index.html").is_file() => {
            return Err(anyhow!("no index.html in {}", web.display()))
        }
        Some(web) => Some(web),
        None => Some(PathBuf::from(DEFAULT_WEB)).filter(|web| web.join("index.html").is_file()),
    };
    if args.exit_with_stdin {
        std::thread::spawn(|| {
            let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
            std::process::exit(0);
        });
    }
    let packages = args.packages.or_else(|| {
        let beside = web.as_deref()?.ancestors().nth(2)?;
        beside.join("sdk/src").is_dir().then(|| beside.into())
    });
    if let Some(packages) = packages {
        // Before there are other threads. mf-js reads it
        std::env::set_var("MATTERFORGE_PACKAGES", std::fs::canonicalize(packages)?);
    }
    let cache = match args.cache {
        Some(cache) => cache,
        None => crate::fabric::home()?.join("cache"),
    };
    let projects = Projects::open(&args.projects, &cache)?;
    let builds = Builds::new(Sdks::open(args.sdks.as_deref(), &cache)?, args.ld, &cache);
    let fabric = if !args.home_assistant || Fabric::has_devices(&dir) {
        Some(Fabric::open(&dir)?)
    } else {
        None
    };
    let token = token(&dir)?;
    let server = Server::http((Ipv4Addr::LOCALHOST, args.port))
        .map_err(|e| anyhow!("listening on port {}: {e}", args.port))?;

    println!("fabric      {}", dir.display());
    println!("devices     {}", args.projects.display());
    if web.is_some() {
        println!("open        http://localhost:{}/#token={token}", args.port);
    } else {
        println!("web IDE     not built: run `node packages/web/build.ts`, or that with --serve and open");
        println!("            http://localhost:5173/#token={token}");
    }
    println!("Keep that link to yourself: it controls the devices. Ctrl+C stops the server.");

    let api = Arc::new(Api {
        fabric,
        boards_join: !args.home_assistant,
        token,
        web,
        projects,
        builds,
        pushes: Mutex::default(),
    });
    for request in server.incoming_requests() {
        // Devices can take a minute to answer, and the page asks for several at once
        let api = api.clone();
        std::thread::spawn(move || api.serve(request));
    }
    Ok(())
}

/// The same after a restart, so that an open page keeps working.
fn token(dir: &Path) -> Result<String> {
    std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    let path = dir.join(TOKEN_FILE);
    if let Ok(token) = std::fs::read_to_string(&path) {
        if token.trim().len() == 32 {
            return Ok(token.trim().to_string());
        }
    }
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("no random numbers: {e}"))?;
    let token = hex::encode(bytes);
    let _ = std::fs::remove_file(&path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options
        .open(&path)
        .with_context(|| format!("writing {}", path.display()))?;
    std::io::Write::write_all(&mut file, token.as_bytes())?;
    Ok(token)
}

struct Api {
    fabric: Option<Fabric>,
    /// Boards that are flashed join the fabric.
    boards_join: bool,
    token: String,
    web: Option<PathBuf>,
    projects: Projects,
    builds: Builds,
    /// The last push to each device, for pages that are opened later.
    pushes: Mutex<HashMap<NodeId, PushId>>,
}

/// What the checks and the routes need of a request.
struct Call<'a> {
    method: &'a Method,
    url: &'a str,
    host: Option<&'a str>,
    origin: Option<&'a str>,
    authorization: Option<&'a str>,
}

struct Reply {
    status: u16,
    content_type: &'static str,
    body: Vec<u8>,
}

impl Reply {
    fn json(status: u16, value: &Value) -> Self {
        Self {
            status,
            content_type: "application/json",
            body: value.to_string().into_bytes(),
        }
    }

    fn error(status: u16, message: impl std::fmt::Display) -> Self {
        Self::json(status, &json!({ "error": message.to_string() }))
    }
}

impl Reply {
    fn file(file: Option<Result<Vec<u8>>>, missing: &str) -> Self {
        match file {
            Some(Ok(body)) => Self {
                status: 200,
                content_type: "application/octet-stream",
                body,
            },
            Some(Err(e)) => Self::error(502, format!("{e:#}")),
            None => Self::error(404, missing),
        }
    }
}

impl Api {
    fn serve(self: &Arc<Self>, mut request: Request) {
        let header = |name: &'static str| {
            let found = request.headers().iter().find(|h| h.field.equiv(name));
            found.map(|h| h.value.as_str().to_string())
        };
        let (host, origin, authorization) =
            (header("Host"), header("Origin"), header("Authorization"));
        let (method, url) = (request.method().clone(), request.url().to_string());
        let call = Call {
            method: &method,
            url: &url,
            host: host.as_deref(),
            origin: origin.as_deref(),
            authorization: authorization.as_deref(),
        };
        let reply = self.answer(&call, request.as_reader());
        let mut response = Response::from_data(reply.body).with_status_code(reply.status);
        for (name, value) in [
            ("Content-Type", reply.content_type),
            ("Cache-Control", "no-cache"),
            ("X-Content-Type-Options", "nosniff"),
            // No other page may put the buttons under its own
            ("Content-Security-Policy", "frame-ancestors 'none'"),
            ("Referrer-Policy", "no-referrer"),
        ] {
            response.add_header(Header::from_bytes(name, value).expect("valid header"));
        }
        let _ = request.respond(response);
    }

    fn answer(self: &Arc<Self>, call: &Call, body: &mut dyn Read) -> Reply {
        let Some(host) = call.host.filter(|host| is_loopback(host)) else {
            return Reply::error(403, "open this page as http://localhost");
        };
        let path = call.url.split(['?', '#']).next().unwrap_or_default();
        let Some(route) = path.strip_prefix("/api/") else {
            return self.file(call.method, path);
        };
        if call.origin.is_some_and(|o| o != format!("http://{host}")) {
            return Reply::error(403, "requests from other sites are not allowed");
        }
        let token = call.authorization.and_then(|a| a.strip_prefix("Bearer "));
        if token != Some(self.token.as_str()) {
            return Reply::error(401, "open the link that `matterforge serve` printed");
        }
        let mut bytes = Vec::new();
        match body.take(MAX_BODY + 1).read_to_end(&mut bytes) {
            Ok(_) if bytes.len() as u64 > MAX_BODY => return Reply::error(413, "too large"),
            Ok(_) => {}
            Err(e) => return Reply::error(400, e),
        }
        let forget = call.url.ends_with("?forget=1");
        if let (Method::Get, ["projects", project, "build", id, name]) =
            (call.method, &route.split('/').collect::<Vec<_>>()[..])
        {
            let file = id
                .parse()
                .ok()
                .and_then(|id| self.builds.file(project, id, name));
            return Reply::file(file, "that build is gone: build it again");
        }
        if let (Method::Get, ["projects", project, "build", id, "for", running, kind]) =
            (call.method, &route.split('/').collect::<Vec<_>>()[..])
        {
            let update = self.update_for(project, id, running, kind);
            return Reply::file(update.transpose(), "there is no delta for that board");
        }
        match self.route(call.method, route, forget, bytes) {
            Some(Ok(value)) => Reply::json(200, &value),
            Some(Err(e)) => Reply::error(502, format!("{e:#}")),
            None => Reply::error(404, "no such endpoint"),
        }
    }

    fn route(
        self: &Arc<Self>,
        method: &Method,
        route: &str,
        forget: bool,
        body: Vec<u8>,
    ) -> Option<Result<Value>> {
        let parts: Vec<&str> = route.split('/').collect();
        let (id, action) = match parts[..] {
            ["nodes"] => {
                return match method {
                    Method::Get => Some(self.nodes()),
                    Method::Post => Some(self.pair(&body)),
                    _ => None,
                }
            }
            ["boards"] if *method == Method::Post => return Some(self.link_boards(&body)),
            ["projects", project, "build"] => {
                return match method {
                    Method::Get => Some(Ok(json!(self.builds.last(project)))),
                    Method::Post => Some(self.build(project, &body)),
                    _ => None,
                }
            }
            ["projects", project, "flash"] if *method == Method::Post => {
                return Some(self.flash(project, &body))
            }
            ["projects", project, "flashed"] if *method == Method::Post => {
                return Some(self.flashed(project, &body))
            }
            ["projects", ref rest @ ..] => return self.projects.route(method, rest, &body),
            ["nodes", id] => (id.parse().ok()?, ""),
            ["nodes", id, action] => (id.parse().ok()?, action),
            _ => return None,
        };
        Some(match (method, action) {
            (Method::Get, "") => self.status(id),
            (Method::Delete, "") => self.remove(id, forget),
            (Method::Post, "pairing") => self.open_pairing(id, &body),
            (Method::Delete, "pairing") => self.close_pairing(id),
            _ => return None,
        })
    }

    fn fabric(&self) -> Result<&Fabric> {
        let fabric = self.fabric.as_ref();
        fabric.context("Home Assistant has the boards: there is no fabric here")
    }

    /// Does not ask the devices, so a page can call it every second.
    fn nodes(&self) -> Result<Value> {
        let Some(fabric) = &self.fabric else {
            return Ok(json!([]));
        };
        let links = self.projects.links()?;
        let pushes = self.pushes.lock().unwrap_or_else(|e| e.into_inner());
        let describe = |node: &Node| {
            let push = pushes.get(&node.id).map(|id| match fabric.push_state(*id) {
                Ok(state) => {
                    let mut json = push_json(*id, &state);
                    if let Ok((sent, whole)) = fabric.push_size(*id) {
                        json["bytes"] = json!(sent);
                        json["wholeBytes"] = json!(whole);
                    }
                    json
                }
                Err(e) => push_json(*id, &PushState::Failed(format!("{e:#}"))),
            });
            let project = links.get(&node.id.to_string());
            json!({ "id": node.id, "name": node.name, "joined": node.joined, "push": push, "project": project })
        };
        Ok(fabric.nodes().iter().map(describe).collect())
    }

    /// Takes the boards that Home Assistant has, and answers which project each of them runs. `rootKey` tells our fabric
    /// from others on them.
    fn link_boards(&self, body: &[u8]) -> Result<Value> {
        let boards: Vec<HomeAssistantBoard> = serde_json::from_slice(body)?;
        let root_key = self.fabric.as_ref().map(Fabric::root_public_key);
        Ok(json!({
            "projects": self.projects.link_boards(&boards)?,
            "rootKey": root_key.transpose()?.map(hex::encode),
        }))
    }

    /// `running` is `<vendor>-<product>-<version>` of the board, and `kind` is `delta` or `whole`.
    fn update_for(
        &self,
        project: &str,
        build: &str,
        running: &str,
        kind: &str,
    ) -> Result<Option<Vec<u8>>> {
        let numbers: Vec<u32> = running
            .split('-')
            .map(str::parse)
            .collect::<Result<_, _>>()?;
        let [vendor, product, version] = numbers[..] else {
            return Err(anyhow!("expected vendor, product and version"));
        };
        let receiver = Receiver {
            vendor_id: vendor.try_into()?,
            product_id: product.try_into()?,
            version,
        };
        let delta = match kind {
            "delta" => true,
            "whole" => false,
            _ => return Err(anyhow!("expected delta or whole")),
        };
        let versions = &self.projects.versions;
        self.builds
            .update_for(versions, project, build.parse()?, &receiver, delta)
    }

    fn close_pairing(&self, id: NodeId) -> Result<Value> {
        self.fabric()?.close_pairing(id)?;
        Ok(json!({}))
    }

    fn remove(&self, id: NodeId, forget: bool) -> Result<Value> {
        if forget {
            self.fabric()?.forget(id)?;
        } else {
            self.fabric()?.remove(id)?;
        }
        self.projects.unlink(&id.to_string())?;
        Ok(json!({}))
    }

    fn pair(&self, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let code = body["code"].as_str().context("`code` is missing")?;
        let name = body["name"].as_str().filter(|name| !name.is_empty());
        let node = self.fabric()?.pair(code, name)?;
        Ok(json!({ "id": node.id, "name": node.name }))
    }

    /// Starts a build, with verbose logs if `debug`. With a `node`, the device gets it as an update.
    fn build(self: &Arc<Self>, project: &str, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let debug = body["debug"].as_bool().unwrap_or(false);
        let node = body["node"].as_u64();
        let id = self.builds.start(project)?;
        let (api, project) = (self.clone(), project.to_string());
        let run = move || {
            let send = |update: Vec<u8>| -> Result<()> {
                let node = node.context("no device")?;
                let push = api.fabric()?.push(node, update)?;
                let mut pushes = api.pushes.lock().unwrap_or_else(|e| e.into_inner());
                pushes.insert(node, push);
                Ok(())
            };
            let send: Option<&dyn Fn(Vec<u8>) -> Result<()>> =
                if node.is_some() { Some(&send) } else { None };
            api.builds.run(&api.projects, &project, debug, send);
        };
        std::thread::Builder::new()
            .name("build".into())
            // Parsing and QuickJS need more than the default of 2 MB
            .stack_size(16 << 20)
            .spawn(run)?;
        Ok(json!({ "id": id }))
    }

    /// Makes a board that is about to be flashed a device of the fabric, unless Home Assistant has the boards. Its factory
    /// data has the key for that, which is not kept here.
    fn flash(&self, project: &str, body: &[u8]) -> Result<Value> {
        if !self.boards_join {
            return Ok(json!({ "node": null, "fctry": null }));
        }
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let mac = body["mac"].as_str().context("`mac` is missing")?;
        let build = body["build"].as_u64().context("`build` is missing")?;
        let build = self.builds.built(project, build)?;
        let made = self.fabric()?.provision(mac, build.product_name())?;
        self.projects.link(project, &made.id.to_string())?;
        let fctry = build.fctry_for(&made.identity)?;
        Ok(json!({ "node": made.id, "fctry": hex::encode(fctry) }))
    }

    /// Notes what a board gets over USB or from Home Assistant, for a delta next time. With a `node`, it is one of ours.
    fn flashed(&self, project: &str, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let build = body["build"].as_u64().context("`build` is missing")?;
        let job = self.builds.last(project).filter(|job| job.id == build);
        let version = job.and_then(|job| job.version);
        let version = version.context("that build is gone")?;
        let firmware = self.builds.file(project, build, "firmware.bin");
        let firmware = firmware.context("that build is gone")??;
        match body["node"].as_u64() {
            Some(node) => self.fabric()?.set_firmware(node, &firmware)?,
            None => self
                .projects
                .versions
                .set_firmware(version, project, &firmware)?,
        }
        Ok(json!({}))
    }

    fn status(&self, id: NodeId) -> Result<Value> {
        let fabric = self.fabric()?;
        let status = fabric.status(id)?;
        let apps: Vec<Value> = fabric
            .paired_with(id)?
            .iter()
            .map(|app| {
                json!({
                    "vendor": app.vendor(),
                    "vendorId": app.vendor_id,
                    "label": app.label,
                    "ours": app.ours,
                })
            })
            .collect();
        Ok(json!({
            "productName": status.product_name,
            "version": status.version,
            "updating": status.updating,
            "apps": apps,
        }))
    }

    fn open_pairing(&self, id: NodeId, body: &[u8]) -> Result<Value> {
        let body: Value = serde_json::from_slice(body).context("expected JSON")?;
        let minutes = body["minutes"].as_u64().unwrap_or(15);
        let minutes = u8::try_from(minutes).context("`minutes` is too large")?;
        let window = self.fabric()?.open_pairing(id, minutes)?;
        let expires = window.expires_at.duration_since(UNIX_EPOCH)?;
        Ok(json!({
            "qr": window.qr,
            "manualCode": window.manual_code,
            "expiresAt": expires.as_millis() as u64,
        }))
    }

    fn file(&self, method: &Method, path: &str) -> Reply {
        if *method != Method::Get {
            return Reply::error(405, "only GET");
        }
        let Some(web) = &self.web else {
            return Reply::error(
                404,
                "the web IDE is not built: run `node packages/web/build.ts`",
            );
        };
        let relative = match path.trim_start_matches('/') {
            "" => "index.html",
            path => path,
        };
        // Names of the build have no escapes, and nothing outside of it is served
        let inside = Path::new(relative)
            .components()
            .all(|part| matches!(part, Component::Normal(_)));
        match std::fs::read(web.join(relative)) {
            Ok(body) if inside => Reply {
                status: 200,
                content_type: content_type(relative),
                body,
            },
            _ => Reply::error(404, "not found"),
        }
    }
}

fn push_json(id: PushId, state: &PushState) -> Value {
    let (name, detail) = match state {
        PushState::WaitingForDevice => ("waiting", Value::Null),
        PushState::Downloading { percent } => ("downloading", json!(percent)),
        PushState::Installing => ("installing", Value::Null),
        PushState::Checking => ("checking", Value::Null),
        PushState::Done => ("done", Value::Null),
        PushState::RolledBack { running } => ("rolledBack", json!(running)),
        PushState::Failed(why) => ("failed", json!(why)),
    };
    json!({ "id": id, "state": name, "detail": detail, "final": state.is_final() })
}

fn is_loopback(host: &str) -> bool {
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "localhost" | "127.0.0.1")
}

fn content_type(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or_default() {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "txt" => "text/plain; charset=utf-8",
        // SDK archives too: as gzip, the browser would unpack them before their hash is checked
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api(dir: &Path) -> Api {
        let web = dir.join("web");
        std::fs::create_dir(&web).unwrap();
        std::fs::write(web.join("index.html"), "<html>").unwrap();
        std::fs::write(dir.join("secret"), "key").unwrap();
        let keys = dir.join("fabric");
        let fabric = Fabric::open(&keys).unwrap();
        Api {
            fabric: Some(fabric),
            boards_join: true,
            token: token(&keys).unwrap(),
            web: Some(web),
            projects: Projects::open(&dir.join("projects"), dir).unwrap(),
            builds: Builds::new(Sdks::open(None, dir).unwrap(), None, dir),
            pushes: Mutex::default(),
        }
    }

    #[test]
    fn only_its_own_page_with_the_token_gets_in() {
        let dir = std::env::temp_dir().join(format!("mf-serve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let api = Arc::new(api(&dir));
        let auth = format!("Bearer {}", api.token);
        let get = |url: &str, host: &str, origin: Option<&str>, authorization: Option<&str>| {
            let call = Call {
                method: &Method::Get,
                url,
                host: Some(host),
                origin,
                authorization,
            };
            api.answer(&call, &mut std::io::empty()).status
        };
        let (host, own, auth) = ("localhost:4180", "http://localhost:4180", Some(&*auth));
        assert_eq!(get("/api/nodes", host, Some(own), auth), 200);
        assert_eq!(get("/api/nodes", host, None, auth), 200);
        assert_eq!(get("/api/nodes", host, Some(own), None), 401);
        assert_eq!(get("/api/nodes", host, Some(own), Some("Bearer ")), 401);
        assert_eq!(
            get("/api/nodes", host, Some("http://evil.example"), auth),
            403
        );
        assert_eq!(get("/api/nodes", "evil.example:4180", None, auth), 403);
        assert_eq!(get("/api/nope", host, None, auth), 404);

        assert_eq!(get("/", host, None, None), 200);
        assert_eq!(get("/../secret", host, None, None), 404);
        assert_eq!(get("//etc/hosts", host, None, None), 404);
        assert_eq!(get("/", "evil.example", None, None), 403);

        assert_eq!(token(&dir.join("fabric")).unwrap(), api.token, "kept");
        drop(api);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
