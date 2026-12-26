use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use rcl_project::VaultField;
use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use ureq::http::Uri;
use ureq::tls::RootCerts;

use super::{Vault, encoded, follow, goes_direct, parse, proxy, roots};

const TOKEN: &str = "hvs.not-a-real-token";

/// A server that answers by the path of the request and keeps every head,
/// with the body after it.
struct Server {
    address: String,
    heads: Arc<Mutex<Vec<String>>>,
}

type Answers = fn(&str) -> (&'static str, String);

impl Server {
    fn start(answers: Answers) -> Server {
        Server::serve(answers, None)
    }

    fn serve(answers: Answers, tls: Option<Arc<ServerConfig>>) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let heads = Arc::new(Mutex::new(Vec::new()));
        let kept = heads.clone();
        let scheme = if tls.is_some() { "https" } else { "http" };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                match &tls {
                    Some(config) => {
                        let server = ServerConnection::new(config.clone()).expect("a session");
                        answer(StreamOwned::new(server, stream), answers, &kept);
                    }
                    None => answer::<TcpStream>(stream, answers, &kept),
                }
            }
        });
        Server {
            address: format!("{scheme}://localhost:{port}"),
            heads,
        }
    }

    fn heads(&self) -> Vec<String> {
        self.heads.lock().expect("the heads").clone()
    }
}

/// Answers one request. A client that ends the handshake sends none.
fn answer<S: Read + Write>(stream: S, answers: Answers, heads: &Mutex<Vec<String>>) {
    let mut stream = BufReader::new(stream);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        match stream.read_line(&mut head) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
    let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
    let length = head.lines().find_map(|line| {
        let (name, value) = line.split_once(": ")?;
        name.eq_ignore_ascii_case("content-length")
            .then(|| value.parse::<usize>().expect("a length"))
    });
    let mut body = vec![0; length.unwrap_or_default()];
    stream.read_exact(&mut body).expect("the body");
    head.push_str(&String::from_utf8(body).expect("UTF-8"));
    heads.lock().expect("the heads").push(head);
    let (status, body) = answers(&path);
    // The first line of the body of a redirect is its place.
    let place = if status.starts_with("30") {
        format!("Location: {body}\r\n")
    } else {
        String::new()
    };
    let stream = stream.get_mut();
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\n{place}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.flush();
}

fn source(path: &str, field: &str, kv: u8) -> VaultField {
    VaultField {
        mount: "secret".into(),
        path: path.into(),
        field: field.into(),
        kv,
    }
}

/// The environment with the server and the token, changed by `more`.
fn environment(address: &str, more: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
    let mut all = vec![
        ("VAULT_ADDR".to_owned(), address.to_owned()),
        ("VAULT_TOKEN".to_owned(), TOKEN.to_owned()),
        ("SSL_CERT_FILE".to_owned(), "/nowhere".to_owned()),
    ];
    for (name, value) in more {
        all.retain(|(known, _)| known != name);
        all.push(((*name).to_owned(), (*value).to_owned()));
    }
    move |name| {
        let found = all.iter().find(|(known, _)| known == name);
        found.map(|(_, value)| value.into())
    }
}

fn ask(address: &str, more: &[(&str, &str)], source: &VaultField) -> Result<String, String> {
    Vault::new(&environment(address, more)).field(source)
}

/// A directory of a test, removed at its end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let path = std::env::temp_dir().join(format!("runcil-vault-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).expect("mkdir");
        Dir(path)
    }

    fn file(&self, name: &str, content: &str) -> String {
        std::fs::write(self.0.join(name), content).expect("write");
        self.0.join(name).display().to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn vault(path: &str) -> (&'static str, String) {
    let ok = |body: &str| ("200 OK", body.to_owned());
    match path {
        "/v1/secret/data/app/db" => ok(
            r#"{"data":{"data":{"password":"p\u00e4ss\n","port":5432},"metadata":{"version":3}}}"#,
        ),
        "/v1/secret/app/db" => ok(r#"{"data":{"password":"old"}}"#),
        "/v1/secret/data/a%20b%3F" => ok(r#"{"data":{"data":{"password":"odd"}}}"#),
        "/v1/secret/data/standby" => ("307 Temporary Redirect", "/v1/secret/data/app/db".into()),
        "/v1/secret/data/circle" => ("307 Temporary Redirect", "/v1/secret/data/circle".into()),
        "/v1/secret/data/away" => ("308 Permanent Redirect", "ftp://example.com/".into()),
        "/v1/secret/data/closed" => (
            "403 Forbidden",
            format!(r#"{{"errors":["permission\n\u001b[31m denied","for {TOKEN}"]}}"#),
        ),
        "/v1/secret/data/long" => (
            "500 Internal Server Error",
            format!(r#"{{"errors":["{}"]}}"#, "\u{e4}".repeat(1000)),
        ),
        "/v1/secret/data/text" => ok("<html>"),
        "/v1/secret/data/flat" => ok(r#"{"data":{"password":"x"}}"#),
        "/v1/secret/data/gone" => (
            "404 Not Found",
            r#"{"data":{"data":null,"metadata":{"deletion_time":"2026-01-01T00:00:00Z"}}}"#.into(),
        ),
        _ => ("404 Not Found", r#"{"errors":[]}"#.into()),
    }
}

#[test]
fn a_field_of_both_versions() {
    let server = Server::start(vault);
    for (path, kv, want) in [
        ("app/db", 2, "p\u{e4}ss\n"),
        ("app/db", 1, "old"),
        ("a b?", 2, "odd"),
        ("standby", 2, "p\u{e4}ss\n"),
    ] {
        let got = ask(&server.address, &[], &source(path, "password", kv));
        assert_eq!(got.as_deref(), Ok(want), "{path} {kv}");
    }
    let slash = format!("{}/", server.address);
    assert!(ask(&slash, &[], &source("app/db", "password", 2)).is_ok());
}

#[test]
fn a_request_has_the_token_and_the_namespace() {
    let server = Server::start(vault);
    let more = [("VAULT_NAMESPACE", "team/a")];
    ask(&server.address, &more, &source("standby", "password", 2)).expect("a value");
    ask(&server.address, &[], &source("app/db", "password", 2)).expect("a value");
    let heads = server.heads();
    let has = |head: &String, line: &str| {
        let line = format!("\r\n{}\r\n", line.to_ascii_lowercase());
        head.to_ascii_lowercase().contains(&line)
    };
    assert_eq!(heads.len(), 3);
    for head in &heads {
        assert!(head.starts_with("GET /v1/secret/data/"), "{head}");
        assert!(has(head, &format!("X-Vault-Token: {TOKEN}")), "{head}");
        assert!(has(head, "X-Vault-Request: true"), "{head}");
    }
    assert!(
        has(&heads[0], "X-Vault-Namespace: team/a") && has(&heads[1], "X-Vault-Namespace: team/a")
    );
    assert!(!heads[2].to_ascii_lowercase().contains("namespace"));
}

#[test]
fn fields_of_one_secret_need_one_request() {
    let server = Server::start(vault);
    let environment = environment(&server.address, &[]);
    let mut vault = Vault::new(&environment);
    assert!(server.heads().is_empty());
    assert!(vault.field(&source("app/db", "password", 2)).is_ok());
    assert!(vault.field(&source("app/db", "user", 2)).is_err());
    assert!(vault.field(&source("app/db", "password", 2)).is_ok());
    assert_eq!(server.heads().len(), 1);
    // An answer that is an error is kept too.
    assert!(vault.field(&source("closed", "a", 2)).is_err());
    assert!(vault.field(&source("closed", "b", 2)).is_err());
    assert_eq!(server.heads().len(), 2);
    assert_eq!(
        vault.field(&source("app/db", "password", 1)).as_deref(),
        Ok("old")
    );
    assert_eq!(server.heads().len(), 3);
}

#[test]
fn an_error_names_the_path_and_no_secret() {
    let server = Server::start(vault);
    let long = format!("status 500: {}...", "\u{e4}".repeat(300));
    for (path, field, want) in [
        (
            "app/db",
            "user",
            "secret/data/app/db in Vault has no field user",
        ),
        (
            "app/db",
            "port",
            "the field port of secret/data/app/db in Vault is not a string",
        ),
        (
            "none",
            "x",
            "for secret/data/none with the status 404: it has no such secret, or",
        ),
        (
            "gone",
            "x",
            "for secret/data/gone with the status 404: it has no such secret, or",
        ),
        (
            "closed",
            "x",
            "for secret/data/closed with the status 403: permission [31m denied; for ...",
        ),
        ("long", "x", &long),
        (
            "text",
            "x",
            "the answer of Vault for secret/data/text is not that of an engine kv of version 2",
        ),
        (
            "flat",
            "x",
            "the answer of Vault for secret/data/flat is not that of an engine kv of version 2",
        ),
        ("circle", "x", "for secret/data/circle with the status 307"),
        (
            "away",
            "x",
            "Vault gave no answer for secret/data/away: it was sent to a place that is no URL",
        ),
    ] {
        let error = ask(&server.address, &[], &source(path, field, 2)).expect_err(path);
        assert!(error.contains(want), "{path}: {error}");
        assert!(
            !error.contains(TOKEN) && !error.contains("p\u{e4}ss"),
            "{error}"
        );
        assert!(!error.contains(char::is_control), "{error:?}");
    }
}

#[test]
fn a_server_that_does_not_answer() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        listener.local_addr().expect("an address").port()
    };
    let address = format!("http://127.0.0.1:{port}");
    let error = ask(&address, &[], &source("app/db", "x", 2)).expect_err("no server");
    assert!(
        error.starts_with("Vault gave no answer for secret/data/app/db: "),
        "{error}"
    );
}

#[test]
fn the_environment_names_the_server_and_the_token() {
    let dir = Dir::new("token");
    let home = dir.0.display().to_string();
    let server = Server::start(vault);
    let field = source("app/db", "password", 2);
    let file = [("VAULT_TOKEN", ""), ("HOME", home.as_str())];
    // A proxy of Vault adds a token of its own.
    let token = || {
        server
            .heads()
            .last()
            .expect("a head")
            .contains("x-vault-token")
    };
    assert!(ask(&server.address, &file, &field).is_ok());
    assert!(!token());
    dir.file(".vault-token", " \n");
    assert!(ask(&server.address, &file, &field).is_ok());
    assert!(!token());
    dir.file(".vault-token", &format!("{TOKEN}\n"));
    assert!(ask(&server.address, &file, &field).is_ok());
    assert!(token());

    for (name, value, want) in [
        ("VAULT_ADDR", "", "the variable VAULT_ADDR is not set"),
        ("VAULT_ADDR", "vault:8200", "VAULT_ADDR is not a URL"),
        ("VAULT_ADDR", "ftp://vault", "VAULT_ADDR is not a URL"),
        (
            "VAULT_ADDR",
            "https://me:hidden@vault",
            "VAULT_ADDR is not a URL",
        ),
        (
            "VAULT_TOKEN",
            "hidden\n",
            "the token of Vault has a character",
        ),
        ("VAULT_NAMESPACE", "a b", "VAULT_NAMESPACE has a character"),
        (
            "VAULT_CACERT",
            "/nowhere/ca.pem",
            "the file /nowhere/ca.pem that VAULT_CACERT names cannot be read",
        ),
    ] {
        let error = ask(&server.address, &[(name, value)], &field).expect_err(value);
        assert!(
            error.starts_with(want) && !error.contains("hidden"),
            "{value}: {error}"
        );
    }
    let empty = dir.file("empty.pem", "nothing\n");
    let error =
        ask(&server.address, &[("VAULT_CACERT", &empty)], &field).expect_err("no certificate");
    assert!(error.ends_with("has no certificate in PEM"), "{error}");
}

/// An authority, and a server for `localhost` with a certificate of it.
fn trusted(answers: Answers) -> (Server, String) {
    let mut params = CertificateParams::new(Vec::new()).expect("a certificate");
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let key = KeyPair::generate().expect("a key");
    let authority = params.self_signed(&key).expect("an authority").pem();
    let issuer = Issuer::new(params, key);
    let key = KeyPair::generate().expect("a key");
    let certificate = CertificateParams::new(vec!["localhost".into()])
        .and_then(|params| params.signed_by(&key, &issuer))
        .expect("a certificate");
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the versions of TLS")
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .expect("a server");
    (Server::serve(answers, Some(Arc::new(config))), authority)
}

#[test]
fn a_server_is_trusted_by_its_authority_only() {
    let dir = Dir::new("tls");
    let (server, authority) = trusted(|path| match path {
        "/v1/secret/data/down" => ("307 Temporary Redirect", "http://localhost:1/v1/x".into()),
        path => vault(path),
    });
    let (_, other) = trusted(vault);
    let (right, wrong) = (
        dir.file("ca.pem", &authority),
        dir.file("other.pem", &other),
    );
    let field = source("app/db", "password", 2);
    // A broken certificate does not hide the others.
    let broken =
        format!("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n{authority}");
    let broken = dir.file("broken.pem", &broken);
    for more in [
        &[("VAULT_CACERT", right.as_str())][..],
        &[("VAULT_CACERT", &broken)],
        &[("SSL_CERT_FILE", &right)],
        &[("SSL_CERT_FILE", &wrong), ("VAULT_CACERT", &right)],
    ] {
        assert!(ask(&server.address, more, &field).is_ok(), "{more:?}");
    }
    let answered = server.heads().len();
    for more in [
        &[][..],
        &[("VAULT_CACERT", wrong.as_str())],
        &[("SSL_CERT_FILE", &right), ("VAULT_CACERT", &wrong)],
    ] {
        let error = ask(&server.address, more, &field).expect_err("no trust");
        assert!(error.contains("certificate"), "{more:?}: {error}");
    }
    assert_eq!(
        server.heads().len(),
        answered,
        "a token went to a server without trust"
    );

    let more = [("VAULT_CACERT", right.as_str())];
    let error = ask(&server.address, &more, &source("down", "x", 2)).expect_err("http");
    assert!(error.ends_with("it was sent from https to http"), "{error}");
}

/// The store of the machine and the roots of the tool count together. A file
/// of `VAULT_CACERT` counts alone.
#[test]
fn the_store_does_not_replace_the_roots_of_the_tool() {
    let own = webpki_root_certs::TLS_SERVER_ROOT_CERTS.len();
    let dir = Dir::new("roots");
    let (_, authority) = trusted(vault);
    let file = dir.file("ca.pem", &authority);
    for (more, want) in [
        (&[("SSL_CERT_FILE", file.as_str())][..], own + 1),
        (&[("VAULT_CACERT", &file)], 1),
    ] {
        match roots(&environment("", more)).expect("roots") {
            RootCerts::Specific(found) => assert_eq!(found.len(), want, "{more:?}"),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn the_place_of_a_redirect() {
    let from: Uri = "https://a:8200/v1/x".parse().expect("a URL");
    for (to, want) in [
        ("https://b:8200/v1/x", Some("https://b:8200/v1/x")),
        ("/v1/y", Some("https://a:8200/v1/y")),
        ("https://b/v1/x?x=1", Some("https://b/v1/x?x=1")),
        ("/v1/y?x=1", Some("https://a:8200/v1/y?x=1")),
        ("http://a:8200/v1/x", None),
        ("//b/v1/x", None),
        ("https://me:x@b/v1/x", None),
        ("", None),
    ] {
        let got = follow(&from, to).ok().map(|uri| uri.to_string());
        assert_eq!(got.as_deref(), want, "{to}");
    }
    assert_eq!(encoded("a/b c\u{e4}%"), "a/b%20c%C3%A4%25");
}

#[test]
fn the_proxy_of_a_server() {
    let choose = |url: &str, more: &[(&str, &str)]| {
        let proxy = proxy(&environment("", more), &parse(url).expect("a URL"));
        proxy.map(|proxy| proxy.map(|proxy| format!("{}:{}", proxy.host(), proxy.port())))
    };
    let some = |text: &str| Ok(Some(text.to_owned()));
    let all = ("ALL_PROXY", "http://all:1");
    for (url, more, want) in [
        ("https://v", &[][..], Ok(None)),
        (
            "https://v",
            &[
                all,
                ("HTTPS_PROXY", "up:2"),
                ("https_proxy", "http://low:3"),
            ],
            some("low:3"),
        ),
        ("https://v", &[all, ("https_proxy", "")], some("all:1")),
        ("http://v", &[("HTTP_PROXY", "http://cgi")], Ok(None)),
        ("http://v", &[("http_proxy", "p")], some("p:80")),
        (
            "http://v",
            &[("http_proxy", "me:x@[fd12::1]/")],
            some("[fd12::1]:80"),
        ),
        ("https://localhost", &[all], Ok(None)),
        ("https://127.0.0.2:8200", &[all], Ok(None)),
        ("https://[::1]:8200", &[all], Ok(None)),
        (
            "https://v.example.com",
            &[all, ("no_proxy", "a, example.com")],
            Ok(None),
        ),
        (
            "https://v.example.com",
            &[all, ("NO_PROXY", "ample.com")],
            some("all:1"),
        ),
    ] {
        assert_eq!(choose(url, more), want, "{url} {more:?}");
    }
    for address in [
        "socks5://me:hidden@p:1",
        "https://me:hidden@p",
        "http://me:hidden@p:x",
    ] {
        let error = choose("https://v", &[("all_proxy", address)]).expect_err(address);
        assert!(
            error.contains("all_proxy") && !error.contains("hidden"),
            "{error}"
        );
    }
}

#[test]
fn what_goes_without_a_proxy() {
    for (entry, host, port, direct) in [
        ("*", "v", 443, true),
        (".example.com", "example.com", 443, true),
        ("example.com:8200", "V.Example.com", 8200, true),
        ("example.com:8200", "example.com", 443, false),
        ("", "v", 443, false),
        (".", "v", 443, false),
        ("10.0.0.0/8", "10.1.2.3", 443, true),
        ("10.0.0.0/8", "11.1.2.3", 443, false),
        ("0.0.0.0/0", "10.1.2.3", 443, true),
        ("0.0.0.0/0", "name", 443, false),
        ("10.0.0.0/33", "10.0.0.0", 443, false),
        ("fd00::/8", "fd12::1", 443, true),
        ("[fd12::1]:8200", "fd12::1", 8200, true),
        ("2.3", "10.1.2.3", 443, false),
    ] {
        assert_eq!(goes_direct(entry, host, port), direct, "{entry} {host}");
    }
}

/// Variables of the environment and two texts of a test.
type Row<'a> = (&'a [(&'a str, &'a str)], &'a str, &'a str);

const SECRET_ID: &str = "not-a-real-secret-id";

fn with_login(path: &str) -> (&'static str, String) {
    match path {
        "/v1/auth/approle/login" | "/v1/auth/machines/web/login" => (
            "200 OK",
            format!(r#"{{"auth":{{"client_token":"{TOKEN}"}}}}"#),
        ),
        "/v1/auth/refused/login" => (
            "400 Bad Request",
            format!(r#"{{"errors":["invalid secret id {SECRET_ID}"]}}"#),
        ),
        "/v1/auth/none/login" => ("404 Not Found", r#"{"errors":[]}"#.to_owned()),
        "/v1/auth/empty/login" => ("200 OK", r#"{"auth":null}"#.to_owned()),
        "/v1/secret/data/denied" => (
            "403 Forbidden",
            r#"{"errors":["permission denied"]}"#.to_owned(),
        ),
        path => vault(path),
    }
}

/// A login with AppRole gives the token of every request (secrets.md,
/// section 8.1).
#[test]
fn a_machine_logs_in_with_approle() {
    let dir = Dir::new("approle");
    let file = dir.file("secret-id", &format!("{SECRET_ID}\n"));
    dir.file(".vault-token", "hvs.of-a-person");
    let home = dir.0.display().to_string();
    let both = format!(r#"{{"role_id":"web","secret_id":"{SECRET_ID}"}}"#);
    let rows: [Row; 4] = [
        (&[("VAULT_SECRET_ID", SECRET_ID)], "approle", &both),
        (&[("VAULT_SECRET_ID_FILE", &file)], "approle", &both),
        (
            &[
                ("VAULT_SECRET_ID", SECRET_ID),
                ("VAULT_APPROLE_MOUNT", "machines/web"),
                ("VAULT_NAMESPACE", "team"),
            ],
            "machines/web",
            &both,
        ),
        // A role can do without a secret id.
        (&[], "approle", r#"{"role_id":"web"}"#),
    ];
    for (more, mount, body) in rows {
        let server = Server::start(with_login);
        let role = [
            ("VAULT_TOKEN", ""),
            ("VAULT_ROLE_ID", "web"),
            ("HOME", &home),
        ];
        let all = [&role, more].concat();
        let environment = environment(&server.address, &all);
        let mut vault = Vault::new(&environment);
        vault
            .field(&source("app/db", "password", 2))
            .expect("a value");
        vault
            .field(&source("app/db", "password", 1))
            .expect("a value");
        let heads = server.heads();
        assert_eq!(heads.len(), 3, "one login: {heads:#?}");
        let login = format!("POST /v1/auth/{mount}/login HTTP/1.1\r\n");
        assert!(heads[0].starts_with(&login), "{}", heads[0]);
        assert!(
            heads[0].ends_with(&format!("\r\n\r\n{body}")),
            "{}",
            heads[0]
        );
        assert!(!heads[0].contains("x-vault-token"), "{}", heads[0]);
        for head in &heads {
            let named = head.contains("x-vault-namespace: team\r\n");
            assert_eq!(named, more.len() == 3, "{head}");
        }
        for head in &heads[1..] {
            assert!(
                head.contains(&format!("x-vault-token: {TOKEN}\r\n")),
                "{head}"
            );
        }
    }
}

#[test]
fn a_login_that_fails_shows_no_secret_id() {
    let server = Server::start(with_login);
    let path = "app/db";
    let rows: [Row; 6] = [
        (
            &[
                ("VAULT_SECRET_ID", SECRET_ID),
                ("VAULT_APPROLE_MOUNT", "refused"),
            ],
            path,
            "Vault answered the request for auth/refused/login with the status 400: invalid \
             secret id ...",
        ),
        (
            &[("VAULT_APPROLE_MOUNT", "none")],
            path,
            "Vault answered the request for auth/none/login with the status 404",
        ),
        (
            &[("VAULT_APPROLE_MOUNT", "empty")],
            path,
            "the answer of Vault for auth/empty/login has no token",
        ),
        (
            &[
                ("VAULT_SECRET_ID", SECRET_ID),
                ("VAULT_SECRET_ID_FILE", "x"),
            ],
            path,
            "VAULT_SECRET_ID and VAULT_SECRET_ID_FILE are both set",
        ),
        (
            &[("VAULT_SECRET_ID_FILE", "/nowhere/id")],
            path,
            "the file /nowhere/id that VAULT_SECRET_ID_FILE names does not exist or is empty",
        ),
        (
            &[("VAULT_ROLE_ID", "")],
            "denied",
            "Vault answered the request for secret/data/denied with the status 403: permission \
             denied. The request had no token: VAULT_TOKEN and VAULT_ROLE_ID are not set, and \
             there is no token in ~/.vault-token",
        ),
    ];
    for (more, path, want) in rows {
        let role = [("VAULT_TOKEN", ""), ("VAULT_ROLE_ID", "web")];
        let mut all: Vec<_> = role.to_vec();
        all.extend(more);
        let error = ask(&server.address, &all, &source(path, "password", 2)).expect_err(want);
        assert_eq!(error, want);
    }
}
