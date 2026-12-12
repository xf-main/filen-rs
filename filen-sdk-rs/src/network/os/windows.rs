//! Windows: the connectivity hints of Windows 10 2004 and later, whose callback runs on the OS's
//! thread pool, and so may run for two changes at once or out of their order: each run reads the
//! hint as it is then (`GetNetworkConnectivityHint`) and reports it under one lock, so that the
//! last report is of the state now, never of a stale change. The exports are looked up at run
//! time, so that the SDK still loads on an older Windows, which then has no watcher. The callback
//! is never unregistered: for an executable only (see `watch_os_network`).

use std::{
	ffi::c_void,
	ptr::{null, null_mut},
	sync::{Mutex, OnceLock, PoisonError},
};

use windows_sys::Win32::{
	Foundation::{HANDLE, NO_ERROR, WIN32_ERROR},
	NetworkManagement::IpHelper::PNETWORK_CONNECTIVITY_HINT_CHANGE_CALLBACK,
	Networking::WinSock::{
		NL_NETWORK_CONNECTIVITY_HINT, NL_NETWORK_CONNECTIVITY_LEVEL_HINT,
		NetworkConnectivityLevelHintNone,
	},
	System::LibraryLoader::{
		GetModuleHandleW, GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
	},
};

/// `NotifyNetworkConnectivityHintChange` (netioapi.h).
type NotifyHintChange = unsafe extern "system" fn(
	callback: PNETWORK_CONNECTIVITY_HINT_CHANGE_CALLBACK,
	context: *const c_void,
	initial_notification: bool,
	handle: *mut HANDLE,
) -> WIN32_ERROR;

/// `GetNetworkConnectivityHint` (netioapi.h).
type GetHint = unsafe extern "system" fn(hint: *mut NL_NETWORK_CONNECTIVITY_HINT) -> WIN32_ERROR;

/// The export that reads the hint as it is now, resolved before the callback is registered.
static GET_HINT: OnceLock<GetHint> = OnceLock::new();

/// Held from reading the hint to reporting it, so that reports land in the order of the reads.
static REPORTING: Mutex<()> = Mutex::new(());

pub(super) fn start() {
	let Some((notify, get_hint)) = exports() else {
		tracing::info!("this Windows gives no connectivity hints; the network counts as online");
		return;
	};
	let _ = GET_HINT.set(get_hint);
	let mut handle: HANDLE = null_mut();
	// The handle is never cancelled: the hints are wanted for the process's life. The initial
	// notification reports the state now.
	// SAFETY: `notify` is the export of that name, whose signature `NotifyHintChange` is, from
	// iphlpapi.dll, which this process never unloads; the callback is a function of the program,
	// valid for its life; the null context is never read, and `handle` is a live local.
	#[allow(unsafe_code)]
	let result = unsafe { notify(Some(hint_changed), null(), true, &raw mut handle) };
	if result != NO_ERROR {
		tracing::warn!(
			"asking Windows for connectivity hints failed (error {result}); the network counts as online"
		);
	}
}

extern "system" fn hint_changed(_context: *const c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
	let _reporting = REPORTING.lock().unwrap_or_else(PoisonError::into_inner);
	super::report(online(current_hint().unwrap_or(hint).ConnectivityLevel));
}

/// The hint as it is now, `None` if Windows does not say.
fn current_hint() -> Option<NL_NETWORK_CONNECTIVITY_HINT> {
	let get_hint = GET_HINT.get()?;
	// all zeros is a valid hint, `Unknown`, which the call overwrites
	let mut hint = NL_NETWORK_CONNECTIVITY_HINT {
		ConnectivityLevel: 0,
		ConnectivityCost: 0,
		ApproachingDataLimit: false,
		OverDataLimit: false,
		Roaming: false,
	};
	// SAFETY: `get_hint` is the export of that name, whose signature `GetHint` is, from
	// iphlpapi.dll, which this process never unloads; `hint` is a live local it writes.
	#[allow(unsafe_code)]
	let result = unsafe { get_hint(&raw mut hint) };
	(result == NO_ERROR).then_some(hint)
}

/// Online at any level but none: local access too, as a captive portal or an intranet without
/// internet may still reach Filen's hosts, and unknown, as without a hint.
fn online(level: NL_NETWORK_CONNECTIVITY_LEVEL_HINT) -> bool {
	level != NetworkConnectivityLevelHintNone
}

/// `NotifyNetworkConnectivityHintChange` and `GetNetworkConnectivityHint` from iphlpapi.dll,
/// loaded from System32 unless it already is; `None` where Windows predates them.
fn exports() -> Option<(NotifyHintChange, GetHint)> {
	let name = windows_sys::w!("iphlpapi.dll");
	// SAFETY: `name` is a NUL-terminated UTF-16 literal; the handle is not freed, as the exports
	// taken from it are used for the process's life.
	#[allow(unsafe_code)]
	let module = unsafe {
		let loaded = GetModuleHandleW(name);
		if loaded.is_null() {
			LoadLibraryExW(name, null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32)
		} else {
			loaded
		}
	};
	if module.is_null() {
		return None;
	}
	// SAFETY: `module` is a loaded module and the names NUL-terminated ASCII literals.
	#[allow(unsafe_code)]
	let (notify, get_hint) = unsafe {
		(
			GetProcAddress(
				module,
				windows_sys::s!("NotifyNetworkConnectivityHintChange"),
			)?,
			GetProcAddress(module, windows_sys::s!("GetNetworkConnectivityHint"))?,
		)
	};
	// SAFETY: the exports have the signatures `NotifyHintChange` and `GetHint` spell (netioapi.h);
	// only the pointers' types change.
	#[allow(unsafe_code)]
	let exports = unsafe {
		(
			std::mem::transmute::<unsafe extern "system" fn() -> isize, NotifyHintChange>(notify),
			std::mem::transmute::<unsafe extern "system" fn() -> isize, GetHint>(get_hint),
		)
	};
	Some(exports)
}

#[cfg(test)]
mod tests {
	use windows_sys::Win32::Networking::WinSock::{
		NetworkConnectivityLevelHintConstrainedInternetAccess, NetworkConnectivityLevelHintHidden,
		NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintLocalAccess,
		NetworkConnectivityLevelHintUnknown,
	};

	use super::*;

	#[test]
	fn only_no_connectivity_is_offline() {
		assert!(!online(NetworkConnectivityLevelHintNone));
		for level in [
			NetworkConnectivityLevelHintUnknown,
			NetworkConnectivityLevelHintLocalAccess,
			NetworkConnectivityLevelHintInternetAccess,
			NetworkConnectivityLevelHintConstrainedInternetAccess,
			NetworkConnectivityLevelHintHidden,
		] {
			assert!(online(level), "{level}");
		}
	}
}
