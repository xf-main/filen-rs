//! Linux: the kernel's routes over netlink. One socket hears every change to links, addresses, rules and
//! routes; after each burst of them, and once at the start, the watcher asks the kernel which route
//! it would take to a public IPv4 address and to a public IPv6 one, as `ip route get` does, its
//! policy rules followed: the device is online while one of them forwards through an interface
//! other than the loopback that is up and running (its link has carrier).

use std::{
	os::fd::{AsFd, AsRawFd, OwnedFd},
	time::{Duration, Instant},
};

use nix::{
	errno::Errno,
	poll::{PollFd, PollFlags, poll},
	sys::{
		socket::{
			AddressFamily, MsgFlags, NetlinkAddr, SockFlag, SockProtocol, SockType, bind, recv,
			sendto, setsockopt, socket, sockopt::ReceiveTimeout,
		},
		time::TimeVal,
	},
};

use super::netlink::{self, Answer, Malformed, PUBLIC_IPV4, PUBLIC_IPV6};

/// The largest datagram read: the kernel's answers to a lookup are a few hundred bytes, its
/// events little more.
const DATAGRAM_LEN: usize = 32 * 1024;

/// How long a lookup waits for the kernel's answer before the network counts as online.
const LOOKUP_TIMEOUT_SECS: i64 = 3;

/// How long a burst of changes must have been quiet before the routes are looked up.
const SETTLE_MS: u16 = 200;

/// The longest a burst of changes holds the lookup back.
const MAX_SETTLE: Duration = Duration::from_secs(2);

#[derive(Debug, thiserror::Error)]
enum LookupError {
	#[error(transparent)]
	Socket(#[from] Errno),
	#[error(transparent)]
	Malformed(#[from] Malformed),
	#[error("the kernel refused the lookup ({0})")]
	Refused(Errno),
	#[error("a datagram of {0} bytes is larger than the buffer")]
	Truncated(usize),
	#[error("the kernel answered a lookup with something else")]
	Unexpected,
}

pub(super) fn start() {
	super::spawn(watch);
}

fn watch() {
	let events = match events_socket() {
		Ok(events) => events,
		Err(error) => {
			tracing::warn!("listening for route changes failed: {error}");
			return;
		}
	};
	let mut buf = vec![0; DATAGRAM_LEN];
	let mut seq = 0u32;
	loop {
		let online = match routed(&mut buf, &mut seq) {
			Ok(routed) => routed,
			Err(error) => {
				tracing::warn!(
					"looking the routes up failed: {error}; the network counts as online"
				);
				true
			}
		};
		super::report(online);
		if let Err(error) = next_burst(&events, &mut buf) {
			tracing::warn!("hearing route changes failed: {error}");
			return;
		}
	}
}

/// A socket that hears the kernel's changes to links, addresses, rules and routes.
fn events_socket() -> Result<OwnedFd, Errno> {
	let events = route_socket()?;
	bind(
		events.as_raw_fd(),
		&NetlinkAddr::new(0, netlink::WATCHED_GROUPS),
	)?;
	Ok(events)
}

fn route_socket() -> Result<OwnedFd, Errno> {
	socket(
		AddressFamily::Netlink,
		SockType::Raw,
		SockFlag::SOCK_CLOEXEC,
		SockProtocol::NetlinkRoute,
	)
}

/// Waits for the next change, then takes every other one already queued, until none came for
/// [`SETTLE`], or for at most [`MAX_SETTLE`] in all: a burst, as a reconfiguration takes the
/// routes down and puts them back, is looked up once, after it. Changes lost to a full socket
/// buffer (`ENOBUFS`) are changes too.
fn next_burst(events: &OwnedFd, buf: &mut [u8]) -> Result<(), Errno> {
	let fd = events.as_raw_fd();
	loop {
		match recv(fd, buf, MsgFlags::empty()) {
			Ok(_) | Err(Errno::ENOBUFS) => break,
			Err(Errno::EINTR) => {}
			Err(error) => return Err(error),
		}
	}
	let started = Instant::now();
	loop {
		loop {
			match recv(fd, buf, MsgFlags::MSG_DONTWAIT) {
				Ok(_) | Err(Errno::ENOBUFS | Errno::EINTR) => {}
				Err(Errno::EAGAIN) => break,
				Err(error) => return Err(error),
			}
		}
		if started.elapsed() >= MAX_SETTLE {
			return Ok(());
		}
		let mut ready = [PollFd::new(events.as_fd(), PollFlags::POLLIN)];
		match poll(&mut ready, SETTLE_MS) {
			Ok(0) => return Ok(()),
			Ok(_) | Err(Errno::EINTR) => {}
			Err(error) => return Err(error),
		}
	}
}

/// Whether the kernel routes either public address, on a socket of its own, so that no change
/// heard meanwhile mixes into the answers, and that gives up on an answer after
/// [`LOOKUP_TIMEOUT_SECS`].
fn routed(buf: &mut [u8], seq: &mut u32) -> Result<bool, LookupError> {
	let lookups = route_socket()?;
	setsockopt(
		&lookups,
		ReceiveTimeout,
		&TimeVal::new(LOOKUP_TIMEOUT_SECS, 0),
	)?;
	for address in [&PUBLIC_IPV4[..], &PUBLIC_IPV6[..]] {
		*seq = seq.wrapping_add(1);
		let oif = match ask(&lookups, buf, *seq, &netlink::route_request(*seq, address))? {
			Answer::Route {
				forwards: true,
				oif: Some(oif),
			} => oif,
			Answer::Route { .. } => continue,
			Answer::Refused(errno) if no_route(Errno::from_raw(errno)) => continue,
			Answer::Refused(errno) => return Err(LookupError::Refused(Errno::from_raw(errno))),
			Answer::Link { .. } => return Err(LookupError::Unexpected),
		};
		*seq = seq.wrapping_add(1);
		match ask(&lookups, buf, *seq, &netlink::link_request(*seq, oif))? {
			Answer::Link { usable: true } => return Ok(true),
			Answer::Link { usable: false } => {}
			Answer::Refused(errno) => return Err(LookupError::Refused(Errno::from_raw(errno))),
			Answer::Route { .. } => return Err(LookupError::Unexpected),
		}
	}
	Ok(false)
}

/// Whether the kernel's refusal of a route lookup says the address has no route: unreachable,
/// prohibited, blackholed (`EINVAL`, the only answer the kernel's FIB gives a blackhole route; the
/// request itself is fixed bytes its tests pin), its network down, or its family off, as on a host
/// booted without IPv6, whose kernel has no route lookup for it.
fn no_route(errno: Errno) -> bool {
	matches!(
		errno,
		Errno::ENETUNREACH
			| Errno::EHOSTUNREACH
			| Errno::EACCES
			| Errno::EPERM
			| Errno::EINVAL
			| Errno::ENETDOWN
			| Errno::EAFNOSUPPORT
			| Errno::EOPNOTSUPP
	)
}

/// Sends `request`, of sequence `seq`, and reads datagrams until its answer.
fn ask(socket: &OwnedFd, buf: &mut [u8], seq: u32, request: &[u8]) -> Result<Answer, LookupError> {
	let fd = socket.as_raw_fd();
	sendto(fd, request, &NetlinkAddr::new(0, 0), MsgFlags::empty())?;
	loop {
		// With MSG_TRUNC, the datagram's whole length, so that one cut short is never read as whole.
		let len = match recv(fd, buf, MsgFlags::MSG_TRUNC) {
			Ok(len) => len,
			Err(Errno::EINTR) => continue,
			Err(error) => return Err(error.into()),
		};
		let datagram = buf.get(..len).ok_or(LookupError::Truncated(len))?;
		if let Some(answer) = netlink::answer(datagram, seq)? {
			return Ok(answer);
		}
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn a_family_the_kernel_has_no_lookup_for_has_no_route() {
		// ipv6.disable=1: no route lookup registered for IPv6; or the family not built in
		assert!(no_route(Errno::EOPNOTSUPP));
		assert!(no_route(Errno::EAFNOSUPPORT));
	}

	#[test]
	fn unreachable_blackholed_and_prohibited_routes_are_no_route() {
		for errno in [
			Errno::ENETUNREACH,
			Errno::EHOSTUNREACH,
			Errno::EINVAL,
			Errno::EACCES,
		] {
			assert!(no_route(errno), "{errno}");
		}
	}

	#[test]
	fn any_other_refusal_is_no_answer_on_the_route() {
		for errno in [Errno::ENOBUFS, Errno::EBUSY, Errno::ENOMEM] {
			assert!(!no_route(errno), "{errno}");
		}
	}
}
