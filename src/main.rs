//! conduit: a reverse proxy built on Pingora.

use conduit::acme;
use conduit::admin;
use conduit::cache;
use conduit::config;
use conduit::config::TcpKeepaliveSection;
use conduit::crowdsec;
use conduit::logger;
use conduit::metrics;
use conduit::reload;
use conduit::runtime;
use conduit::tls;
use conduit::upstream;

use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use arc_swap::ArcSwap;
use clap::{Parser, Subcommand};
use log::{info, warn};
use pingora::apps::HttpServerOptions;
use pingora::listeners::tls::TlsSettings;
use pingora::listeners::{L4BufferSettings, ListenerConfig, TcpSocketOptions};
use pingora::protocols::TcpKeepalive;
use pingora::proxy::http_proxy_service_with_name;
use pingora::server::configuration::{Opt, ServerConf};
use pingora::server::{RunArgs, Server};
use pingora::services::background::background_service;

use conduit::accesslog::AccessLog;
use conduit::proxy::{Conduit, ReloadStatus, Shared};

#[cfg(feature = "mimalloc")]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// `[::]` is IPv6-only so it can sit next to `0.0.0.0` on the same port instead of failing
/// with "address in use" on dual-stack hosts.
fn socket_options(addr: &str, keepalive: Option<&TcpKeepaliveSection>) -> TcpSocketOptions {
    let mut o = TcpSocketOptions::default();
    if addr.starts_with('[') {
        o.ipv6_only = Some(true);
    }
    o.tcp_keepalive = keepalive.map(|k| TcpKeepalive {
        idle: k.idle.0,
        interval: k.interval.0,
        count: k.count,
        user_timeout: k.user_timeout.0,
    });
    o
}

/// A listening endpoint. Pingora serializes the response header into the connection's
/// write buffer and flushes it before any body that does not fit; with its 1460-byte
/// default a 2 KB response goes out as two packets, and the client ACKs the first one on
/// its own. A larger buffer sends header and body together.
fn listener(
    addr: &str,
    write_buffer: usize,
    keepalive: Option<&TcpKeepaliveSection>,
) -> ListenerConfig {
    ListenerConfig::tcp(addr)
        .tcp_socket_options(socket_options(addr, keepalive))
        .l4_buffer(L4BufferSettings::default().write(write_buffer))
}

const DEFAULT_CONFIG: &str = "/etc/conduit/conduit.yaml";

#[derive(Parser)]
#[command(name = "conduit", version, about = "Reverse proxy built on Pingora")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the proxy
    Run {
        #[arg(short, long, default_value = DEFAULT_CONFIG)]
        config: PathBuf,
        /// Run in the background (needed for graceful upgrades under systemd)
        #[arg(short, long)]
        daemon: bool,
        /// Take the listening sockets over from a running conduit (graceful upgrade)
        #[arg(short, long)]
        upgrade: bool,
    },
    /// Validate the configuration and load every certificate, then exit
    Check {
        #[arg(short, long, default_value = DEFAULT_CONFIG)]
        config: PathBuf,
    },
    /// Send a test message to every `notify` target, then exit
    NotifyTest {
        #[arg(short, long, default_value = DEFAULT_CONFIG)]
        config: PathBuf,
    },
    /// Accounts, API tokens, configuration revisions, audit and backups (`admin.management`)
    #[cfg(feature = "management")]
    Manage {
        #[arg(short, long, default_value = DEFAULT_CONFIG)]
        config: PathBuf,
        #[command(subcommand)]
        cmd: conduit::management::cli::ManageCmd,
    },
}

/// Opt this process in or out of transparent huge pages (`server.transparent_huge_pages`).
/// The setting survives fork and exec, so it covers the daemonized process too. Pages
/// already faulted in keep their size, hence the opt-out first thing in `main`.
fn huge_pages(enabled: bool) {
    // SAFETY: PR_SET_THP_DISABLE takes integer arguments only.
    let r = unsafe {
        libc::prctl(
            libc::PR_SET_THP_DISABLE,
            libc::c_ulong::from(!enabled),
            0 as libc::c_ulong,
            0 as libc::c_ulong,
            0 as libc::c_ulong,
        )
    };
    if r != 0 {
        warn!(
            "transparent huge pages setting: {}",
            std::io::Error::last_os_error()
        );
    }
}

fn main() -> ExitCode {
    huge_pages(false);
    let cli = Cli::parse();
    logger::init();
    let result = match cli.cmd {
        Cmd::Run {
            config,
            daemon,
            upgrade,
        } => run(&config, daemon, upgrade),
        Cmd::Check { config } => check(&config),
        Cmd::NotifyTest { config } => notify_test(&config),
        #[cfg(feature = "management")]
        Cmd::Manage { config, cmd } => conduit::management::cli::run(&config, cmd),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("conduit: {e}");
            ExitCode::FAILURE
        }
    }
}

fn notify_test(path: &Path) -> Result<(), String> {
    let cfg = config::load(path)?;
    let section = cfg
        .notify
        .as_ref()
        .ok_or_else(|| format!("{}: no notify section", path.display()))?;
    let plan = conduit::notify::Plan::build(section, &mut Vec::new())?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?
        .block_on(plan.send_test())
}

fn check(path: &Path) -> Result<(), String> {
    let cfg = config::load(path)?;
    config::check_admin(&cfg.admin)?;
    let built = runtime::build(&cfg, Some(path.to_path_buf()), None)?;
    println!(
        "config ok: {} sites, {} host names, {} upstream pools",
        built.runtime.sites.len(),
        built.runtime.router.len(),
        built.runtime.pools.len()
    );
    for p in built.runtime.pools.values() {
        let backends: Vec<String> = p.status().iter().map(|b| b.label.to_string()).collect();
        let refresh = p
            .resolve_status()
            .map(|r| format!(", resolved every {:?}", r.interval))
            .unwrap_or_default();
        println!(
            "  upstream {} ({:?}{refresh}): {}",
            p.name,
            p.balance,
            if backends.is_empty() {
                "no address yet".to_string()
            } else {
                backends.join(", ")
            }
        );
    }
    for c in built.certs.summary() {
        println!("  cert {c}");
    }
    if let Some(plan) = &built.runtime.crowdsec {
        let appsec = if plan.appsec.is_some() {
            ", appsec"
        } else {
            ""
        };
        println!("  crowdsec {}{appsec}", plan.lapi_url);
    }
    if let Some(plan) = &built.runtime.acme {
        println!("  acme {} (storage {})", plan.directory, plan.dir.display());
        for site in &plan.sites {
            let stored = if site.path.exists() {
                "stored"
            } else {
                "not issued yet"
            };
            println!("    site {}: {} ({stored})", site.id, site.hosts.join(", "));
        }
    }
    for w in &built.warnings {
        println!("  warning: {w}");
    }
    Ok(())
}

fn run(path: &Path, daemon: bool, upgrade: bool) -> Result<(), String> {
    let (cfg, text) = config::load_text(path)?;
    config::check_admin(&cfg.admin)?;
    if cfg.server.transparent_huge_pages {
        huge_pages(true);
    }
    metrics::init();
    cache::apply(&cfg.cache);
    let mut built = runtime::build(&cfg, Some(path.to_path_buf()), None)?;
    built.runtime.config_sha256 = reload::sha256(&text);
    for w in &built.warnings {
        warn!("{w}");
    }
    // Pingora's own responses (an unparsable request, CONNECT) say what conduit's say.
    pingora::protocols::http::set_server_header(built.runtime.server_header.clone());
    info!(
        "conduit {}: {} host names, {} upstream pools, {} certificates",
        env!("CARGO_PKG_VERSION"),
        built.runtime.router.len(),
        built.runtime.pools.len(),
        cfg.tls.certs.len()
    );

    let shared = Arc::new(Shared {
        runtime: ArcSwap::from_pointee(built.runtime),
        certs: Arc::new(ArcSwap::from_pointee(built.certs)),
        access_log: AccessLog::new(
            cfg.access_log.path.as_ref().map(PathBuf::from),
            cfg.access_log.queue_capacity,
            cfg.server.threads,
        ),
        config_path: path.to_path_buf(),
        listen: cfg.listen.clone(),
        admin: cfg.admin.clone(),
        server: cfg.server.clone(),
        access_log_settings: cfg.access_log.clone(),
        stream_listeners: conduit::streams::listeners(&cfg.streams),
        started: SystemTime::now(),
        last_reload: Mutex::new(ReloadStatus {
            at: SystemTime::now(),
            ok: true,
            error: None,
        }),
        reload_now: tokio::sync::Notify::new(),
        acme_wake: tokio::sync::Notify::new(),
        acme: acme::Status::default(),
        // With work stealing a request may move between threads; there is no worker to keep
        // connections on.
        pool_per_worker: !cfg.server.work_stealing && cfg.server.threads > 1,
    });
    reload::record(&shared, None);
    let core = reload::ReloadCore::new(shared.clone(), Some(text));

    let s = &cfg.server;
    let conf = ServerConf {
        version: 1,
        threads: s.threads.max(1),
        work_stealing: s.work_stealing,
        pid_file: s.pid_file.clone(),
        upgrade_sock: s.upgrade_sock.clone(),
        error_log: s.error_log.clone(),
        daemon,
        // The parent of a daemon exits only once the child is ready to take over the
        // listeners, so systemd sends SIGQUIT to the old process at the right time and a
        // reload whose new process fails aborts instead of leaving nothing listening.
        daemon_wait_for_ready: daemon,
        daemon_ready_timeout_seconds: NonZeroU64::new(60),
        upstream_keepalive_pool_size: s.upstream_keepalive_pool_size,
        grace_period_seconds: Some(s.shutdown_grace.0.as_secs()),
        graceful_shutdown_timeout_seconds: Some(s.shutdown_timeout.0.as_secs()),
        ..ServerConf::default()
    };
    let opt = Opt {
        upgrade,
        daemon,
        nocapture: false,
        test: false,
        conf: None,
    };
    let mut server = Server::new_with_opt_and_conf(opt, conf);
    // Bootstrap (taking over listeners from the old process on upgrade) runs after the fork.
    let bootstrap = server.bootstrap_as_a_service();

    // Session ticket keys before the first handshake: the shared ones, or (when the directory
    // cannot be used) this process's own, as before.
    let tickets = conduit::tickets::Store::new(&cfg.tls.session_tickets);
    match tickets.refresh() {
        Ok(()) => match tickets.dir() {
            Some(d) => info!("TLS session ticket keys shared in {}", d.display()),
            None => info!("TLS session ticket keys in memory (tls.session_tickets.dir unset)"),
        },
        Err(e) => warn!("TLS session ticket keys: {e}; using keys of this process only"),
    }
    let mut proxy = http_proxy_service_with_name(
        &server.configuration,
        Conduit::new(shared.clone()),
        "conduit",
    );
    let write_buffer = cfg.server.write_buffer.0.unwrap_or(0) as usize;
    let keepalive = cfg.listen.tcp_keepalive.as_ref();
    // Before TLS or HTTP: PROXY protocol headers and connections CrowdSec has banned.
    let proxy_listeners = cfg
        .listen
        .proxy_protocol
        .as_ref()
        .map(conduit::proxyproto::ProxyListeners::new)
        .transpose()
        .map_err(|e| format!("listen.proxy_protocol: {e}"))?;
    if let Some(p) = &cfg.listen.proxy_protocol {
        info!(
            "PROXY protocol expected on {} from {}",
            p.listeners.join(", "),
            p.trusted.join(", ")
        );
    }
    proxy
        .endpoints()
        .set_pre_tls_callback(Arc::new(conduit::proxyproto::Arrival {
            proxy: proxy_listeners,
            shared: shared.clone(),
        }));
    let mut o = HttpServerOptions::default();
    o.h2c = cfg.listen.h2c;
    o.h1_header_timeout = Some(cfg.server.client_header_timeout.0);
    if let Some(app) = proxy.app_logic_mut() {
        app.server_options = Some(o);
        if cfg.listen.h2_websocket {
            // SETTINGS_ENABLE_CONNECT_PROTOCOL: without it clients never send `:protocol`.
            let mut h2 = pingora::protocols::http::v2::server::default_h2_options();
            h2.enable_connect_protocol();
            app.h2_options = Some(h2);
        }
    }
    for addr in &cfg.listen.http {
        proxy.add_listener(listener(addr, write_buffer, keepalive));
    }
    for addr in &cfg.listen.https {
        let resolver = tls::CertResolver::new(shared.certs.clone());
        let mut settings = TlsSettings::with_callbacks(Box::new(resolver))
            .map_err(|e| format!("tls settings: {e}"))?;
        settings.enable_h2();
        tls::ask_client_certs(&mut settings, shared.clone());
        conduit::tickets::attach(&mut settings);
        conduit::ocsp::attach(&mut settings);
        proxy.add_listener(listener(addr, write_buffer, keepalive).tls(settings));
    }
    server.add_service(proxy).add_dependency(&bootstrap);
    #[cfg(feature = "management")]
    let management = cfg.admin.management.as_ref().map(|m| {
        conduit::management::Management::new(m.clone(), cfg.admin.tls.is_some(), core.clone())
    });
    if let Some(addr) = &cfg.admin.listen {
        let svc = admin::service(
            shared.clone(),
            addr,
            #[cfg(feature = "management")]
            management.clone(),
        )?;
        server.add_service(svc).add_dependency(&bootstrap);
    }
    #[cfg(feature = "management")]
    if let Some(m) = management {
        server.add_service(background_service(
            "management",
            conduit::management::Service { management: m },
        ));
    }
    server.add_service(background_service(
        "health",
        upstream::HealthService::new(shared.clone()),
    ));
    server.add_service(background_service(
        "acme",
        acme::AcmeService::new(shared.clone()),
    ));
    server.add_service(background_service(
        "crowdsec",
        crowdsec::Service::new(shared.clone()),
    ));
    for s in cfg.streams.iter().filter(|s| s.enabled) {
        if s.protocol.tcp() {
            let mut svc = pingora::services::listening::Service::new(
                format!("stream {}", s.id),
                conduit::streams::TcpApp::new(shared.clone(), s.id.clone()),
            );
            for addr in &s.listen {
                svc.add_tcp_with_settings(addr, socket_options(addr, keepalive));
            }
            server.add_service(svc).add_dependency(&bootstrap);
        }
        if s.protocol.udp() {
            server.add_service(background_service(
                &format!("stream {} udp", s.id),
                conduit::streams::UdpService::new(shared.clone(), s.id.clone(), s.listen.clone()),
            ));
        }
        info!(
            "stream {}: {} on {} to {}",
            s.id,
            match s.protocol {
                conduit::config::StreamProtocol::Tcp => "tcp",
                conduit::config::StreamProtocol::Udp => "udp",
                conduit::config::StreamProtocol::Both => "tcp and udp",
            },
            s.listen.join(", "),
            s.upstream.join(", ")
        );
    }
    server.add_service(background_service(
        "ocsp",
        conduit::ocsp::Service::new(shared.clone()),
    ));
    server.add_service(background_service(
        "tls tickets",
        conduit::tickets::Service::new(tickets.clone()),
    ));
    server.add_service(background_service(
        "opentelemetry",
        conduit::otel::Service::new(shared.clone()),
    ));
    server.add_service(background_service(
        "notify",
        conduit::notify::Service::new(shared.clone()),
    ));
    server.add_service(background_service(
        "reload",
        reload::Reloader::new(core.clone(), cfg.tls.watch_interval.0),
    ));
    server.run(RunArgs::default());
    // Every runtime has stopped. Connections still open then (upgraded ones) were dropped and
    // logged on the way out: write what is buffered before exiting.
    shared.access_log.flush(std::time::Duration::from_secs(2));
    std::process::exit(0)
}
