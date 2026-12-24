//! The HTTP client of the tool.

use std::sync::Arc;

use ureq::Agent;
use ureq::config::ConfigBuilder;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::typestate::AgentScope;
use ureq::unversioned::transport::DefaultConnector;

/// A client that trusts `roots`: rustls on ring. `adjust` gives the limits
/// and the other settings. Without a setting of its own, ureq takes the proxy
/// from the variables `ALL_PROXY`, `HTTPS_PROXY`, `HTTP_PROXY` and `NO_PROXY`.
///
/// ureq tries the addresses of a host one after the other and shares the
/// time to connect among them, the first getting the most. A network
/// without a route for IPv6 would spend all of it on the IPv6 addresses,
/// which a resolver gives first, so the resolver here alternates the families.
pub fn agent(
    roots: RootCerts,
    adjust: impl FnOnce(ConfigBuilder<AgentScope>) -> ConfigBuilder<AgentScope>,
) -> Agent {
    // The design takes ring, the provider of the runtime. rustls marks it
    // deprecated because ring has no post-quantum key exchange.
    #[allow(deprecated)]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(crypto)
        .root_certs(roots)
        .build();
    let config = adjust(Agent::config_builder().tls_config(tls)).build();
    Agent::with_parts(config, DefaultConnector::new(), Interleave::default())
}

/// The resolver of ureq, with the addresses in the order IPv6, IPv4, IPv6
/// and so on, starting with the family of the first address (RFC 8305,
/// section 4).
#[derive(Debug, Default)]
struct Interleave(ureq::unversioned::resolver::DefaultResolver);

impl ureq::unversioned::resolver::Resolver for Interleave {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        config: &ureq::config::Config,
        timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        // The resolver of ureq reports a name without an address as an
        // error of the connection, which another attempt could cure.
        let addrs = self.0.resolve(uri, config, timeout).map_err(|e| match e {
            ureq::Error::Io(_) => ureq::Error::HostNotFound,
            e => e,
        })?;
        let Some(first) = addrs.first() else {
            return Ok(addrs);
        };
        let (mut same, mut other): (Vec<_>, Vec<_>) =
            addrs.iter().partition(|a| a.is_ipv6() == first.is_ipv6());
        same.reverse();
        other.reverse();
        let mut out = self.empty();
        while let Some(a) = same.pop() {
            out.push(a);
            if let Some(b) = other.pop() {
                out.push(b);
            }
        }
        while let Some(b) = other.pop() {
            out.push(b);
        }
        Ok(out)
    }
}
