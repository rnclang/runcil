//! The source `vault` of `runcil.yaml`: a field of a secret in a server of
//! HashiCorp Vault (secrets.md of rnclang/rnclang, section 8.1).
//!
//! A message names a variable, a path and a status. It holds no token, no
//! value and no address: an address of a proxy can hold a password.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read};
use std::net::IpAddr;
use std::path::PathBuf;
use std::time::Duration;

use rcl_project::VaultField;
use rcl_toolchain::http;
use serde_json::Value;
use ureq::Proxy;
use ureq::http::Uri;
use ureq::tls::{Certificate, PemItem, RootCerts, parse_pem};

/// Start a program on behalf of a scenario without passing the login
/// variables of the tool. The tool can still use them for later requests.
pub(crate) fn scenario_command(program: impl AsRef<std::ffi::OsStr>) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command
        .env_remove("VAULT_TOKEN")
        .env_remove("VAULT_SECRET_ID");
    command
}

/// The time for one request, from the search of the address to the last byte
/// of the answer.
const LIMIT: Duration = Duration::from_secs(30);

/// The largest answer. Vault takes no secret above 1 MiB.
const LARGEST_ANSWER: u64 = 4 << 20;

/// The largest text of the server in a message, in characters.
const LONGEST_REASON: usize = 300;

/// The certificate store of a machine is the first of these files that
/// exists, after the one that `SSL_CERT_FILE` names (network.md, section 3.1).
const STORES: [&str; 5] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/ssl/cert.pem",
];

/// The largest file of certificates that is read.
const LARGEST_STORE: u64 = 4 << 20;

/// Gives the variables of the environment.
type Variables<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// The server that the environment names, with the secrets that were read.
/// Nothing connects before the first field is asked for.
pub struct Vault<'a> {
    variables: Variables<'a>,
    server: Option<Result<Server, String>>,
    /// The fields of a secret, by its path in the API.
    answers: HashMap<String, Result<Value, String>>,
}

struct Server {
    /// The address without a `/` at its end.
    address: String,
    /// The token. A proxy of Vault can add its own.
    token: Option<String>,
    /// The secret id of the login, which no message may show.
    secret_id: Option<String>,
    namespace: Option<String>,
    roots: RootCerts,
}

impl<'a> Vault<'a> {
    pub fn new(variables: Variables<'a>) -> Vault<'a> {
        Vault {
            variables,
            server: None,
            answers: HashMap::new(),
        }
    }

    /// The value of a field. Fields of one secret need one request.
    pub fn field(&mut self, source: &VaultField) -> Result<String, String> {
        let VaultField {
            mount, path, field, ..
        } = source;
        let path = match source.kv {
            1 => format!("{mount}/{path}"),
            _ => format!("{mount}/data/{path}"),
        };
        let variables = self.variables;
        let server = self
            .server
            .get_or_insert_with(|| Server::of(variables))
            .as_ref()
            .map_err(Clone::clone)?;
        let answer = self
            .answers
            .entry(path.clone())
            .or_insert_with(|| server.read(variables, &path, source.kv));
        match answer.as_ref().map_err(Clone::clone)?.get(field) {
            Some(Value::String(value)) => Ok(value.clone()),
            Some(_) => Err(format!(
                "the field {field} of {path} in Vault is not a string"
            )),
            None => Err(format!("{path} in Vault has no field {field}")),
        }
    }
}

/// The value of a variable. An empty one counts as not set.
fn variable(variables: Variables<'_>, name: &str) -> Result<Option<String>, String> {
    match variables(name) {
        Some(value) if !value.is_empty() => match value.into_string() {
            Ok(value) => Ok(Some(value)),
            Err(_) => Err(format!("the variable {name} is not UTF-8")),
        },
        _ => Ok(None),
    }
}

impl Server {
    fn of(variables: Variables<'_>) -> Result<Server, String> {
        let get = |name| variable(variables, name);
        let address = get("VAULT_ADDR")?.ok_or("the variable VAULT_ADDR is not set")?;
        let address = address.trim_end_matches('/').to_owned();
        parse(&address).ok_or("VAULT_ADDR is not a URL such as https://vault.example.com:8200")?;
        let namespace = get("VAULT_NAMESPACE")?;
        in_header("VAULT_NAMESPACE", namespace.as_deref())?;
        let mut server = Server {
            address,
            token: None,
            secret_id: None,
            namespace,
            roots: roots(variables)?,
        };
        let token = match (get("VAULT_TOKEN")?, get("VAULT_ROLE_ID")?) {
            (Some(token), _) => Some(token),
            (None, Some(role)) => Some(server.login(variables, &role)?),
            (None, None) => token_file(variables)?,
        };
        in_header("the token of Vault", token.as_deref())?;
        server.token = token;
        Ok(server)
    }

    /// The token of a login with AppRole.
    fn login(&mut self, variables: Variables<'_>, role: &str) -> Result<String, String> {
        let get = |name| variable(variables, name);
        self.secret_id = match (get("VAULT_SECRET_ID")?, get("VAULT_SECRET_ID_FILE")?) {
            (Some(_), Some(_)) => {
                return Err("VAULT_SECRET_ID and VAULT_SECRET_ID_FILE are both set".to_owned());
            }
            (Some(id), None) => Some(id),
            (None, Some(path)) => match text_of(&PathBuf::from(&path))? {
                Some(id) => Some(id),
                None => {
                    return Err(format!(
                        "the file {path} that VAULT_SECRET_ID_FILE names does not exist or is empty"
                    ));
                }
            },
            (None, None) => None,
        };
        let mount = get("VAULT_APPROLE_MOUNT")?.unwrap_or_else(|| "approle".to_owned());
        let path = format!("auth/{}/login", mount.trim_matches('/'));
        let mut body = serde_json::Map::new();
        body.insert("role_id".to_owned(), role.into());
        if let Some(id) = &self.secret_id {
            body.insert("secret_id".to_owned(), id.as_str().into());
        }
        let body = Value::Object(body).to_string();
        let answer = self.request(variables, &path, Some(&body))?;
        let token = answer
            .as_ref()
            .and_then(|a| a["auth"]["client_token"].as_str());
        match token {
            Some(token) if !token.is_empty() => Ok(token.to_owned()),
            _ => Err(format!("the answer of Vault for {path} has no token")),
        }
    }

    /// The fields of the secret at `path`.
    fn read(&self, variables: Variables<'_>, path: &str, kv: u8) -> Result<Value, String> {
        let body = self.request(variables, path, None)?;
        let fields = body.and_then(|mut body| {
            let data = body.get_mut("data")?.take();
            match (kv, data) {
                (1, data) => Some(data),
                (_, mut data) => Some(data.get_mut("data")?.take()),
            }
        });
        fields.filter(Value::is_object).ok_or_else(|| {
            format!("the answer of Vault for {path} is not that of an engine kv of version {kv}")
        })
    }

    /// The answer with the status 200 to a `GET` of `path`, or to a `POST` of
    /// `body`. `None` if it is no JSON.
    fn request(
        &self,
        variables: Variables<'_>,
        path: &str,
        body: Option<&str>,
    ) -> Result<Option<Value>, String> {
        let url = format!("{}/v1/{}", self.address, encoded(path));
        let mut url = parse(&url).ok_or_else(|| format!("{path} is no path of Vault"))?;
        let mut moved = false;
        let (status, answer) = loop {
            let no_answer = |why: String| format!("Vault gave no answer for {path}: {why}");
            let mut response = self.send(variables, &url, body).map_err(no_answer)?;
            let status = response.status().as_u16();
            // A server that is not the active one sends the tool to that one.
            if matches!(status, 307 | 308) && !moved {
                let to = response.headers().get("location");
                let to = to.and_then(|to| to.to_str().ok()).unwrap_or_default();
                url = follow(&url, to).map_err(no_answer)?;
                moved = true;
                continue;
            }
            let answer = response.body_mut().with_config().limit(LARGEST_ANSWER);
            let answer = answer.read_to_vec().map_err(|e| no_answer(reason(&e)))?;
            break (status, answer);
        };
        let answer: Option<Value> = serde_json::from_slice(&answer).ok();
        match status {
            200 => Ok(answer),
            _ => Err(self.refused(path, status, answer.as_ref(), body.is_some())),
        }
    }

    fn send(
        &self,
        variables: Variables<'_>,
        url: &Uri,
        body: Option<&str>,
    ) -> Result<ureq::http::Response<ureq::Body>, String> {
        let proxy = proxy(variables, url)?;
        let agent = http::agent(self.roots.clone(), |config| {
            config
                .timeout_global(Some(LIMIT))
                .http_status_as_error(false)
                .max_redirects(0)
                .proxy(proxy)
                .user_agent(concat!("runcil/", env!("CARGO_PKG_VERSION")))
        });
        let headers = [
            ("X-Vault-Request", Some("true")),
            ("X-Vault-Token", self.token.as_deref()),
            ("X-Vault-Namespace", self.namespace.as_deref()),
        ];
        let headers = headers.into_iter().filter_map(|(k, v)| Some((k, v?)));
        let sent = match body {
            None => headers
                .fold(agent.get(url), |request, (k, v)| request.header(k, v))
                .call(),
            Some(body) => headers
                .fold(agent.post(url), |request, (k, v)| request.header(k, v))
                .header("Content-Type", "application/json")
                .send(body),
        };
        sent.map_err(|e| reason(&e))
    }

    /// The message for an answer with another status than 200.
    fn refused(&self, path: &str, status: u16, body: Option<&Value>, login: bool) -> String {
        let errors = body.and_then(|body| body.get("errors")?.as_array());
        let texts: Vec<&str> = errors
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        // The server writes the text, so it may be long, hold escape sequences
        // of a terminal, or repeat what it got.
        let mut text = texts.join("; ");
        for hidden in self.token.iter().chain(&self.secret_id) {
            text = text.replace(hidden, "...");
        }
        let words: Vec<&str> = text
            .split(|c: char| c.is_whitespace() || c.is_control())
            .filter(|word| !word.is_empty())
            .collect();
        let mut text: String = words.join(" ");
        if let Some((end, _)) = text.char_indices().nth(LONGEST_REASON) {
            text.truncate(end);
            text.push_str("...");
        }
        let text = match (text.is_empty(), status) {
            (false, _) => format!(": {text}"),
            (true, 404) if !login => {
                ": it has no such secret, or the engine has another version than kv says".to_owned()
            }
            (true, _) => String::new(),
        };
        let token = match (&self.token, login) {
            (None, false) => {
                ". The request had no token: VAULT_TOKEN and VAULT_ROLE_ID are not set, and there \
                 is no token in ~/.vault-token"
            }
            _ => "",
        };
        format!("Vault answered the request for {path} with the status {status}{text}{token}")
    }
}

/// The reason of an error of the client.
fn reason(error: &ureq::Error) -> String {
    match error {
        ureq::Error::Timeout(_) => format!("it did not come in {} s", LIMIT.as_secs()),
        ureq::Error::BodyExceedsLimit(_) => {
            format!("it is larger than {} MiB", LARGEST_ANSWER >> 20)
        }
        ureq::Error::HostNotFound => "the server has no address".to_owned(),
        error => error.to_string(),
    }
}

/// A URL with the scheme `http` or `https`, a host, and no user.
fn place(url: &str) -> Option<Uri> {
    let uri: Uri = url.parse().ok()?;
    let known = matches!(uri.scheme_str(), Some("http" | "https"));
    let authority = uri.authority()?.as_str();
    (known && !authority.contains('@') && !uri.host()?.is_empty()).then_some(uri)
}

/// A URL that this tool puts together. It has no query either.
fn parse(url: &str) -> Option<Uri> {
    place(url).filter(|uri| uri.query().is_none())
}

/// The place that a server sends the tool to. The token goes there too, so
/// it never goes from `https` to `http`.
fn follow(from: &Uri, to: &str) -> Result<Uri, String> {
    let secure = |uri: &Uri| uri.scheme_str() == Some("https");
    let to = match (
        to.starts_with('/') && !to.starts_with("//"),
        from.authority(),
    ) {
        (true, Some(host)) => {
            let scheme = if secure(from) { "https" } else { "http" };
            place(&format!("{scheme}://{host}{to}"))
        }
        _ => place(to),
    };
    let to = to.ok_or("it was sent to a place that is no URL")?;
    if secure(from) && !secure(&to) {
        return Err("it was sent from https to http".to_owned());
    }
    Ok(to)
}

/// A path with every byte that has a meaning in a URL as `%` and two digits.
fn encoded(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Refuses a value that no header of a request can hold.
fn in_header(name: &str, value: Option<&str>) -> Result<(), String> {
    if value.is_some_and(|value| !value.bytes().all(|b| b.is_ascii_graphic())) {
        return Err(format!(
            "{name} has a character that a request cannot hold, such as a space or a line feed"
        ));
    }
    Ok(())
}

/// The token that the client of Vault keeps after a login, if there is one.
fn token_file(variables: Variables<'_>) -> Result<Option<String>, String> {
    match variables("HOME").filter(|home| !home.is_empty()) {
        Some(home) => text_of(&PathBuf::from(home).join(".vault-token")),
        None => Ok(None),
    }
}

/// The text of a file without the white space around it. `None` if there is
/// no file or no text.
fn text_of(path: &std::path::Path) -> Result<Option<String>, String> {
    let bytes = match read(path, 64 << 10) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(format!(
                "the file {} cannot be read: {error}",
                path.display()
            ));
        }
        Ok(bytes) => bytes,
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| format!("the file {} is not UTF-8", path.display()))?;
    Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty()))
}

fn read(path: &std::path::Path, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What the certificate of the server has to lead to: a certificate of
/// `VAULT_CACERT`, or without it one of the store of the machine or one that
/// the tool carries (network.md, section 3.1).
fn roots(variables: Variables<'_>) -> Result<RootCerts, String> {
    let given = |name| {
        variables(name)
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    };
    if let Some(path) = given("VAULT_CACERT") {
        let what = format!("the file {} that VAULT_CACERT names", path.display());
        let bytes =
            read(&path, LARGEST_STORE).map_err(|e| format!("{what} cannot be read: {e}"))?;
        let found = certificates(&bytes);
        if found.is_empty() {
            return Err(format!("{what} has no certificate in PEM"));
        }
        return Ok(found.into());
    }
    let stores = STORES.iter().map(PathBuf::from);
    let store = given("SSL_CERT_FILE")
        .into_iter()
        .chain(stores)
        .find(|path| path.exists());
    let found = store.and_then(|path| read(&path, LARGEST_STORE).ok());
    let own = webpki_root_certs::TLS_SERVER_ROOT_CERTS.iter();
    let mut all: Vec<_> = own.map(|root| Certificate::from_der(root)).collect();
    all.extend(certificates(&found.unwrap_or_default()));
    Ok(all.into())
}

/// The certificates of a text in PEM. One that cannot be read is passed over.
fn certificates(pem: &[u8]) -> Vec<Certificate<'static>> {
    parse_pem(pem)
        .filter_map(|item| match item {
            Ok(PemItem::Certificate(certificate)) => Some(certificate),
            _ => None,
        })
        .collect()
}

/// The proxy for `url` (network.md, section 3.2).
fn proxy(variables: Variables<'_>, url: &Uri) -> Result<Option<Proxy>, String> {
    let secure = url.scheme_str() == Some("https");
    let host = url.host().unwrap_or_default();
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let port = url.port_u16().unwrap_or(if secure { 443 } else { 80 });
    let address = host.parse::<IpAddr>().ok();
    if host.eq_ignore_ascii_case("localhost") || address.is_some_and(|ip| ip.is_loopback()) {
        return Ok(None);
    }
    // HTTP_PROXY in capitals is not read: a CGI program gets it from a header
    // of a request.
    let names: &[&str] = match secure {
        true => &["https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"],
        false => &["http_proxy", "all_proxy", "ALL_PROXY"],
    };
    let first = |names: &[&'static str]| {
        for &name in names {
            if let Some(value) = variable(variables, name)? {
                return Ok::<_, String>(Some((name, value)));
            }
        }
        Ok(None)
    };
    let Some((name, value)) = first(names)? else {
        return Ok(None);
    };
    if let Some((_, direct)) = first(&["no_proxy", "NO_PROXY"])?
        && direct
            .split(',')
            .any(|entry| goes_direct(entry.trim(), host, port))
    {
        return Ok(None);
    }
    // An address without a scheme, such as `proxy:3128`, is common.
    let value = match value.contains("://") {
        true => value,
        false => format!("http://{value}"),
    };
    let place = value.strip_prefix("http://").filter(|place| {
        // ureq takes the port 80 for one that is no number.
        let place = place.trim_end_matches('/');
        let place = place.rsplit_once('@').map_or(place, |(_, place)| place);
        let port = place.rsplit_once(':');
        let port = port.filter(|(host, _)| !host.starts_with('[') || host.ends_with(']'));
        port.is_none_or(|(_, port)| port.parse::<u16>().is_ok())
    });
    match place.and_then(|_| Proxy::new(&value).ok()) {
        Some(proxy) => Ok(Some(proxy)),
        None => Err(format!(
            "the proxy that {name} names cannot be used: it is no URL with the scheme http"
        )),
    }
}

/// Whether an entry of `no_proxy` names the server: `*`, a name with its
/// subdomains, an address, or a block in CIDR notation, each with an optional
/// port.
fn goes_direct(entry: &str, host: &str, port: u16) -> bool {
    // An IPv6 address without brackets has colons and no port.
    let whole = entry.parse::<IpAddr>().is_ok() || block(entry).is_some();
    let (name, its_port) = match entry.rsplit_once(':') {
        Some((name, digits)) if !whole => match digits.parse::<u16>() {
            Ok(port) => (name, Some(port)),
            Err(_) => (entry, None),
        },
        _ => (entry, None),
    };
    if its_port.is_some_and(|its_port| its_port != port) {
        return false;
    }
    if name == "*" {
        return true;
    }
    let name = name.trim_start_matches('[').trim_end_matches(']');
    if let Ok(host) = host.parse::<IpAddr>() {
        return match block(name) {
            Some((network, bits)) => within(host, network, bits),
            None => name.parse() == Ok(host),
        };
    }
    let name = name.trim_matches('.').to_ascii_lowercase();
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    !name.is_empty()
        && host
            .strip_suffix(&name)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// A block of addresses such as `10.0.0.0/8`.
fn block(text: &str) -> Option<(IpAddr, u32)> {
    let (address, bits) = text.split_once('/')?;
    let address: IpAddr = address.parse().ok()?;
    let bits: u32 = bits.parse().ok()?;
    (bits <= if address.is_ipv4() { 32 } else { 128 }).then_some((address, bits))
}

fn within(host: IpAddr, network: IpAddr, bits: u32) -> bool {
    let (host, network, width) = match (host, network) {
        (IpAddr::V4(h), IpAddr::V4(n)) => (u32::from(h).into(), u32::from(n).into(), 32),
        (IpAddr::V6(h), IpAddr::V6(n)) => (u128::from(h), u128::from(n), 128),
        _ => return false,
    };
    // A shift by the whole width of the number has no result: a block of zero
    // bits holds every address.
    let differs: u128 = host ^ network;
    differs.checked_shr(width - bits).unwrap_or(0) == 0
}

#[cfg(test)]
mod tests;
