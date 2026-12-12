//! The route and link lookups the Linux watcher asks the kernel for over `NETLINK_ROUTE`, and the
//! answers it reads: the route the kernel would take to an address, as `ip route get` asks, and
//! whether an interface can carry it. In the host's byte order, as netlink is. The constants are
//! the kernel's ABI (`linux/netlink.h`, `linux/rtnetlink.h`, `linux/if.h`).

/// The multicast groups whose messages make the watcher look the routes up again: links,
/// addresses, routes and policy rules, IPv4 and IPv6.
#[cfg(target_os = "linux")]
pub(super) const WATCHED_GROUPS: u32 = RTMGRP_LINK
	| RTMGRP_IPV4_IFADDR
	| RTMGRP_IPV4_ROUTE
	| RTMGRP_IPV4_RULE
	| RTMGRP_IPV6_IFADDR
	| RTMGRP_IPV6_ROUTE
	| RTMGRP_IPV6_RULE;

#[cfg(target_os = "linux")]
const RTMGRP_LINK: u32 = 0x1;
#[cfg(target_os = "linux")]
const RTMGRP_IPV4_IFADDR: u32 = 0x10;
#[cfg(target_os = "linux")]
const RTMGRP_IPV4_ROUTE: u32 = 0x40;
#[cfg(target_os = "linux")]
const RTMGRP_IPV4_RULE: u32 = 0x80;
#[cfg(target_os = "linux")]
const RTMGRP_IPV6_IFADDR: u32 = 0x100;
#[cfg(target_os = "linux")]
const RTMGRP_IPV6_ROUTE: u32 = 0x400;
/// `RTNLGRP_IPV6_RULE` (19), which has no `RTMGRP_` name, as its bit.
#[cfg(target_os = "linux")]
const RTMGRP_IPV6_RULE: u32 = 1 << (19 - 1);

/// Public addresses a route is looked up toward, one per family. Nothing is sent to them.
pub(super) const PUBLIC_IPV4: [u8; 4] = [1, 1, 1, 1];
pub(super) const PUBLIC_IPV6: [u8; 16] = [
	0x26, 0x06, 0x47, 0x00, 0x47, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11,
];

/// `struct nlmsghdr`.
const HEADER_LEN: usize = 16;
/// `struct rtmsg`.
const RTMSG_LEN: usize = 12;
/// `struct ifinfomsg`.
const IFINFOMSG_LEN: usize = 16;
/// `struct rtattr`.
const RTATTR_LEN: usize = 4;

const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWLINK: u16 = 16;
const RTM_GETLINK: u16 = 18;
const RTM_NEWROUTE: u16 = 24;
const RTM_GETROUTE: u16 = 26;

const NLM_F_REQUEST: u16 = 0x1;

const AF_INET: u8 = 2;
const AF_INET6: u8 = 10;
const RTA_DST: u16 = 1;
const RTA_OIF: u16 = 4;
/// A route that forwards: unreachable, blackhole, prohibit, local and the rest are other types.
const RTN_UNICAST: u8 = 1;
/// `RTNH_F_DEAD | RTNH_F_LINKDOWN`: a route whose next hop is gone or whose link is down.
const RTNH_F_DOWN: u32 = 0x1 | 0x10;
const IFF_UP: u32 = 0x1;
const IFF_LOOPBACK: u32 = 0x8;
/// Set while the interface's operational state is up: its link has carrier.
const IFF_RUNNING: u32 = 0x40;

/// The request for the route the kernel would take to `address`, an IPv4 address of 4 bytes or
/// an IPv6 one of 16: `RTM_GETROUTE` without a dump, as `ip route get` sends it.
pub(super) fn route_request(seq: u32, address: &[u8]) -> Vec<u8> {
	let family = if address.len() == 4 {
		AF_INET
	} else {
		AF_INET6
	};
	let bits = u8::try_from(address.len() * 8).expect("at most 128 bits (should be impossible)");
	let attr_len = RTATTR_LEN + address.len();
	let mut request = header(RTM_GETROUTE, seq, HEADER_LEN + RTMSG_LEN + attr_len);
	request.extend_from_slice(&[family, bits, 0, 0, 0, 0, 0, 0]);
	request.extend_from_slice(&0u32.to_ne_bytes());
	request.extend_from_slice(
		&u16::try_from(attr_len)
			.expect("20 bytes at most (should be impossible)")
			.to_ne_bytes(),
	);
	request.extend_from_slice(&RTA_DST.to_ne_bytes());
	request.extend_from_slice(address);
	request
}

/// The request for the interface of index `index`: `RTM_GETLINK` without a dump.
pub(super) fn link_request(seq: u32, index: u32) -> Vec<u8> {
	let mut request = header(RTM_GETLINK, seq, HEADER_LEN + IFINFOMSG_LEN);
	// family, padding, type
	request.extend_from_slice(&[0; 4]);
	request.extend_from_slice(&index.to_ne_bytes());
	// flags, change
	request.extend_from_slice(&[0; 8]);
	request
}

/// A request's header, of a message `len` bytes long, its body still to come.
fn header(kind: u16, seq: u32, len: usize) -> Vec<u8> {
	let mut message = Vec::with_capacity(len);
	let len = u32::try_from(len).expect("a request is a few dozen bytes (should be impossible)");
	message.extend_from_slice(&len.to_ne_bytes());
	message.extend_from_slice(&kind.to_ne_bytes());
	message.extend_from_slice(&NLM_F_REQUEST.to_ne_bytes());
	message.extend_from_slice(&seq.to_ne_bytes());
	message.extend_from_slice(&0u32.to_ne_bytes());
	message
}

/// What the kernel answered a lookup.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Answer {
	/// The route it would take: whether it forwards over a link that is up, and through which
	/// interface.
	Route { forwards: bool, oif: Option<u32> },
	/// The interface asked about: whether it can carry the route, up and running (with carrier)
	/// and not the loopback.
	Link { usable: bool },
	/// It refused the request with this errno, as positive.
	Refused(i32),
}

/// A message ran past its datagram, or was shorter than its header says.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("the kernel's netlink answer is malformed")]
pub(super) struct Malformed;

/// The answer to the request of `seq` that `datagram` holds, if it holds one; messages of another
/// sequence are skipped.
pub(super) fn answer(datagram: &[u8], seq: u32) -> Result<Option<Answer>, Malformed> {
	let mut rest = datagram;
	while !rest.is_empty() {
		let header = rest.get(..HEADER_LEN).ok_or(Malformed)?;
		let len = usize::try_from(u32_at(header, 0)).map_err(|_| Malformed)?;
		if len < HEADER_LEN {
			return Err(Malformed);
		}
		let body = rest.get(HEADER_LEN..len).ok_or(Malformed)?;
		if u32_at(header, 8) == seq {
			match u16_at(header, 4) {
				// a dump's end carries an error as an error message does
				NLMSG_ERROR | NLMSG_DONE => {
					let code = i32::from_ne_bytes(array_at(body, 0).ok_or(Malformed)?);
					// 0 is an acknowledgement, which is not asked for
					if code != 0 {
						return Ok(Some(Answer::Refused(code.saturating_neg())));
					}
				}
				RTM_NEWROUTE => return route(body).map(Some),
				RTM_NEWLINK => return link(body).map(Some),
				_ => {}
			}
		}
		// Each message starts on a 4-byte boundary; the last one may end without its padding.
		let next = len.checked_next_multiple_of(4).ok_or(Malformed)?;
		rest = rest.get(next..).unwrap_or_default();
	}
	Ok(None)
}

/// The route an `RTM_NEWROUTE` body names.
fn route(body: &[u8]) -> Result<Answer, Malformed> {
	let rtmsg = body.get(..RTMSG_LEN).ok_or(Malformed)?;
	let flags = u32::from_ne_bytes(array_at(rtmsg, 8).ok_or(Malformed)?);
	let forwards = rtmsg.get(7) == Some(&RTN_UNICAST) && flags & RTNH_F_DOWN == 0;
	let mut oif = None;
	let mut attrs = body.get(RTMSG_LEN..).unwrap_or_default();
	while attrs.len() >= RTATTR_LEN {
		let len = usize::from(u16_at(attrs, 0));
		if len < RTATTR_LEN {
			return Err(Malformed);
		}
		let value = attrs.get(RTATTR_LEN..len).ok_or(Malformed)?;
		if u16_at(attrs, 2) == RTA_OIF {
			oif = Some(u32::from_ne_bytes(array_at(value, 0).ok_or(Malformed)?));
		}
		let next = len.checked_next_multiple_of(4).ok_or(Malformed)?;
		attrs = attrs.get(next..).unwrap_or_default();
	}
	Ok(Answer::Route { forwards, oif })
}

/// The interface an `RTM_NEWLINK` body names.
fn link(body: &[u8]) -> Result<Answer, Malformed> {
	let flags = u32::from_ne_bytes(array_at(body, 8).ok_or(Malformed)?);
	Ok(Answer::Link {
		usable: flags & (IFF_UP | IFF_RUNNING | IFF_LOOPBACK) == IFF_UP | IFF_RUNNING,
	})
}

fn array_at<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
	bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// A field of a header or attribute already checked to be whole.
fn u32_at(header: &[u8], at: usize) -> u32 {
	u32::from_ne_bytes(array_at(header, at).expect("inside the header (should be impossible)"))
}

/// A field of a header or attribute already checked to be whole.
fn u16_at(header: &[u8], at: usize) -> u16 {
	u16::from_ne_bytes(array_at(header, at).expect("inside the header (should be impossible)"))
}

#[cfg(test)]
mod tests {
	use super::*;

	const SEQ: u32 = 7;

	/// A netlink message of type `kind` and sequence `seq` around `body`, padded to 4 bytes.
	fn message(kind: u16, seq: u32, body: &[u8]) -> Vec<u8> {
		let mut message = header(kind, seq, HEADER_LEN + body.len());
		message.extend_from_slice(body);
		message.resize(message.len().next_multiple_of(4), 0);
		message
	}

	fn attr(kind: u16, value: &[u8]) -> Vec<u8> {
		let mut attr = u16::try_from(RTATTR_LEN + value.len())
			.unwrap()
			.to_ne_bytes()
			.to_vec();
		attr.extend_from_slice(&kind.to_ne_bytes());
		attr.extend_from_slice(value);
		attr.resize(attr.len().next_multiple_of(4), 0);
		attr
	}

	/// An `RTM_NEWROUTE` for a route of type `kind`, with `flags`, through `oif` if any, with a
	/// table attribute before it.
	fn route_answer(kind: u8, flags: u32, oif: Option<u32>) -> Vec<u8> {
		let mut body = vec![AF_INET, 32, 0, 0, 254, 2, 0, kind];
		body.extend_from_slice(&flags.to_ne_bytes());
		// RTA_TABLE
		body.extend(attr(15, &254u32.to_ne_bytes()));
		body.extend(attr(RTA_DST, &PUBLIC_IPV4));
		if let Some(oif) = oif {
			body.extend(attr(RTA_OIF, &oif.to_ne_bytes()));
		}
		message(RTM_NEWROUTE, SEQ, &body)
	}

	fn link_answer(flags: u32) -> Vec<u8> {
		let mut body = vec![0, 0, 1, 0];
		body.extend_from_slice(&2u32.to_ne_bytes());
		body.extend_from_slice(&flags.to_ne_bytes());
		body.extend_from_slice(&0u32.to_ne_bytes());
		message(RTM_NEWLINK, SEQ, &body)
	}

	fn refused(errno: i32) -> Vec<u8> {
		let mut body = errno.saturating_neg().to_ne_bytes().to_vec();
		body.extend_from_slice(&route_request(SEQ, &PUBLIC_IPV4)[..HEADER_LEN]);
		message(NLMSG_ERROR, SEQ, &body)
	}

	fn forwarding(oif: Option<u32>) -> Result<Option<Answer>, Malformed> {
		Ok(Some(Answer::Route {
			forwards: true,
			oif,
		}))
	}

	#[test]
	fn an_ipv4_lookup_asks_for_the_route_to_its_address() {
		let request = route_request(SEQ, &PUBLIC_IPV4);
		assert_eq!(request.len(), 36);
		assert_eq!(u32_at(&request, 0), 36);
		assert_eq!(u16_at(&request, 4), 26);
		assert_eq!(u16_at(&request, 6), 1);
		assert_eq!(u32_at(&request, 8), SEQ);
		assert_eq!(&request[16..20], &[2, 32, 0, 0]);
		assert_eq!(u16_at(&request, 28), 8);
		assert_eq!(u16_at(&request, 30), 1);
		assert_eq!(&request[32..], &[1, 1, 1, 1]);
	}

	#[test]
	fn an_ipv6_lookup_asks_for_the_route_to_its_address() {
		let request = route_request(SEQ, &PUBLIC_IPV6);
		assert_eq!(request.len(), 48);
		assert_eq!(u32_at(&request, 0), 48);
		assert_eq!(&request[16..18], &[10, 128]);
		assert_eq!(u16_at(&request, 28), 20);
		assert_eq!(&request[32..], &PUBLIC_IPV6);
	}

	#[test]
	fn a_link_lookup_names_its_index() {
		let request = link_request(SEQ, 3);
		assert_eq!(request.len(), 32);
		assert_eq!(u32_at(&request, 0), 32);
		assert_eq!(u16_at(&request, 4), 18);
		assert_eq!(u32_at(&request, 20), 3);
	}

	#[test]
	fn a_forwarding_route_names_its_interface() {
		assert_eq!(
			answer(&route_answer(1, 0, Some(2)), SEQ),
			forwarding(Some(2))
		);
	}

	#[test]
	fn a_route_of_another_type_does_not_forward() {
		// local, blackhole, unreachable, prohibit
		for kind in [2, 6, 7, 8] {
			assert_eq!(
				answer(&route_answer(kind, 0, Some(2)), SEQ),
				Ok(Some(Answer::Route {
					forwards: false,
					oif: Some(2)
				})),
				"{kind}"
			);
		}
	}

	#[test]
	fn a_route_whose_next_hop_is_dead_or_down_does_not_forward() {
		for flags in [0x1, 0x10] {
			assert_eq!(
				answer(&route_answer(1, flags, Some(2)), SEQ),
				Ok(Some(Answer::Route {
					forwards: false,
					oif: Some(2)
				})),
				"{flags}"
			);
		}
	}

	#[test]
	fn a_route_without_an_interface_names_none() {
		assert_eq!(answer(&route_answer(1, 0, None), SEQ), forwarding(None));
	}

	#[test]
	fn a_link_carries_routes_only_up_running_and_not_the_loopback() {
		let cases = [
			// IFF_UP | IFF_BROADCAST | IFF_RUNNING | IFF_MULTICAST
			(0x1043, true),
			// IFF_UP | IFF_LOOPBACK | IFF_RUNNING
			(0x49, false),
			// IFF_UP | IFF_BROADCAST | IFF_MULTICAST: no carrier
			(0x1003, false),
			// IFF_BROADCAST | IFF_MULTICAST: down
			(0x1002, false),
		];
		for (flags, usable) in cases {
			assert_eq!(
				answer(&link_answer(flags), SEQ),
				Ok(Some(Answer::Link { usable })),
				"{flags:#x}"
			);
		}
	}

	#[test]
	fn an_error_answer_is_the_kernels_errno() {
		assert_eq!(answer(&refused(101), SEQ), Ok(Some(Answer::Refused(101))));
	}

	#[test]
	fn a_done_with_an_error_is_refused() {
		assert_eq!(
			answer(&message(NLMSG_DONE, SEQ, &(-16i32).to_ne_bytes()), SEQ),
			Ok(Some(Answer::Refused(16)))
		);
	}

	#[test]
	fn an_acknowledgement_is_no_answer() {
		assert_eq!(answer(&refused(0), SEQ), Ok(None));
	}

	#[test]
	fn messages_of_another_sequence_are_skipped() {
		let stray = message(RTM_NEWLINK, SEQ + 1, &link_answer(0x1043)[HEADER_LEN..]);
		assert_eq!(
			answer(&[stray.clone(), route_answer(1, 0, Some(2))].concat(), SEQ),
			forwarding(Some(2))
		);
		assert_eq!(answer(&stray, SEQ), Ok(None));
	}

	#[test]
	fn a_message_longer_than_its_datagram_is_malformed() {
		let mut datagram = route_answer(1, 0, Some(2));
		datagram.truncate(HEADER_LEN + 4);
		assert_eq!(answer(&datagram, SEQ), Err(Malformed));
	}

	#[test]
	fn a_length_shorter_than_the_header_is_malformed() {
		let mut datagram = refused(101);
		datagram[0..4].copy_from_slice(&15u32.to_ne_bytes());
		assert_eq!(answer(&datagram, SEQ), Err(Malformed));
	}

	#[test]
	fn the_largest_length_is_malformed_not_a_panic() {
		let mut datagram = refused(101);
		datagram[0..4].copy_from_slice(&u32::MAX.to_ne_bytes());
		assert_eq!(answer(&datagram, SEQ), Err(Malformed));
	}

	#[test]
	fn a_datagram_cut_inside_a_header_is_malformed() {
		assert_eq!(answer(&[0; HEADER_LEN - 1], SEQ), Err(Malformed));
	}

	#[test]
	fn a_route_shorter_than_its_rtmsg_is_malformed() {
		assert_eq!(
			answer(
				&message(RTM_NEWROUTE, SEQ, &[2, 32, 0, 0, 254, 2, 0, 1]),
				SEQ
			),
			Err(Malformed)
		);
	}

	#[test]
	fn an_attribute_running_past_its_route_is_malformed() {
		let mut body = vec![AF_INET, 32, 0, 0, 254, 2, 0, 1];
		body.extend_from_slice(&0u32.to_ne_bytes());
		body.extend_from_slice(&64u16.to_ne_bytes());
		body.extend_from_slice(&RTA_OIF.to_ne_bytes());
		body.extend_from_slice(&2u32.to_ne_bytes());
		assert_eq!(
			answer(&message(RTM_NEWROUTE, SEQ, &body), SEQ),
			Err(Malformed)
		);
	}

	#[test]
	fn an_attribute_shorter_than_its_header_is_malformed() {
		let mut body = vec![AF_INET, 32, 0, 0, 254, 2, 0, 1];
		body.extend_from_slice(&0u32.to_ne_bytes());
		body.extend_from_slice(&2u16.to_ne_bytes());
		body.extend_from_slice(&RTA_OIF.to_ne_bytes());
		assert_eq!(
			answer(&message(RTM_NEWROUTE, SEQ, &body), SEQ),
			Err(Malformed)
		);
	}

	#[test]
	fn the_last_message_may_end_without_its_padding() {
		let mut odd = message(NLMSG_ERROR, SEQ, &[0; 5]);
		odd.truncate(HEADER_LEN + 5);
		assert_eq!(answer(&odd, SEQ), Ok(None));
	}
}
