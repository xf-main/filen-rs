//! The OS's own word on whether the device has a network, for a host that has none of its own to
//! give the SDK (see [`watch_os_network`]).

use std::sync::OnceLock;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use http::Uri;
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
use hyper_util::client::proxy::matcher::Matcher;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
// The route lookups' wire format, read on every host so that its tests run on every host.
#[cfg(any(target_os = "linux", test))]
mod netlink;
#[cfg(windows)]
mod windows;

/// Starts watching the OS's network, once per process: every change the OS reports goes to
/// [`set_network_online`](super::set_network_online), the state at the start included. On macOS
/// the device is online while it has a global IPv4 or IPv6 state (`State:/Network/Global/IPv4`,
/// `.../IPv6` in the dynamic store); on Windows while its connectivity hint is anything but none,
/// local access included (Windows 10 2004 and later, none on older ones); on Linux while the
/// kernel routes a public IPv4 or IPv6 address, its policy rules followed, over a forwarding route
/// through an interface other than loopback, whose link is up. It runs on a thread of its own,
/// never stopped, or on the OS's own on Windows. Where it cannot start, or stops, or on any other
/// OS, the network counts as online, as without a watcher: the transfers' own failures still tell.
///
/// Not started where a proxy carries the SDK's requests (the environment's `HTTPS_PROXY`,
/// `ALL_PROXY` and `NO_PROXY`, and the system's proxy settings on macOS and Windows, as the SDK's
/// requests read them): the proxy may reach Filen while the device has no route of its own.
///
/// For an executable that keeps the SDK for its whole run: what it starts is never stopped, and on
/// Windows the OS keeps calling into the process until it exits, so a library that can be unloaded
/// must not call it.
pub fn watch_os_network() {
	static WATCHING: OnceLock<()> = OnceLock::new();
	WATCHING.get_or_init(|| {
		#[cfg(any(target_os = "linux", target_os = "macos", windows))]
		if proxied() {
			tracing::info!(
				"a proxy carries the requests; not watching the network, which counts as online"
			);
			return;
		}
		#[cfg(target_os = "linux")]
		linux::start();
		#[cfg(target_os = "macos")]
		macos::start();
		#[cfg(windows)]
		windows::start();
		#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
		tracing::debug!("no network watcher on this OS; the network counts as online");
	});
}

/// Whether a proxy carries the requests to any of Filen's hosts, as the SDK's requests read the
/// settings.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn proxied() -> bool {
	let proxies = Matcher::from_system();
	let transfer_hosts = [
		crate::consts::random_egest_url(),
		crate::consts::random_ingest_url(),
	]
	.into_iter()
	.filter_map(|url| crate::consts::transfer_hosts(url.strip_prefix("https://")?))
	.flatten();
	std::iter::once(crate::consts::random_gateway_url())
		.filter_map(|url| url.strip_prefix("https://"))
		.chain(transfer_hosts)
		.filter_map(|host| format!("https://{host}/").parse::<Uri>().ok())
		.any(|uri| proxies.intercept(&uri).is_some())
}

/// Passes on what the OS reports, as it reports it.
#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn report(online: bool) {
	tracing::debug!(online, "the OS reports the network");
	super::set_network_online(online);
}

/// Runs `watch` on a thread of its own, left to run: once it returns, or panics, the network
/// counts as online again, the watcher no longer there to say otherwise.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn spawn(watch: fn()) {
	let spawned = std::thread::Builder::new()
		// at most 15 bytes, which Linux keeps of a thread's name
		.name("filen-os-net".to_owned())
		.spawn(move || {
			if std::panic::catch_unwind(watch).is_err() {
				tracing::warn!("the network watcher failed");
			}
			tracing::info!("the network watcher stopped; the network counts as online");
			super::set_network_online(true);
		});
	if let Err(error) = spawned {
		tracing::warn!(
			"starting the network watcher failed: {error}; the network counts as online"
		);
	}
}
