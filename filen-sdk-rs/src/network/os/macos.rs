//! macOS: the dynamic store's global IPv4 and IPv6 states, which configd holds while the device
//! has a primary service of that family. A run loop on the watcher's thread hears each change to
//! either key.

use system_configuration::{
	core_foundation::{
		array::CFArray,
		runloop::{CFRunLoop, kCFRunLoopDefaultMode},
		string::CFString,
	},
	dynamic_store::{SCDynamicStore, SCDynamicStoreBuilder, SCDynamicStoreCallBackContext},
};

const IPV4: &str = "State:/Network/Global/IPv4";
const IPV6: &str = "State:/Network/Global/IPv6";

pub(super) fn start() {
	super::spawn(watch);
}

fn watch() {
	let store = SCDynamicStoreBuilder::new("filen-sdk-rs")
		.callback_context(SCDynamicStoreCallBackContext {
			callout: changed,
			info: (),
		})
		.build();
	let keys = CFArray::from_CFTypes(&[CFString::new(IPV4), CFString::new(IPV6)]);
	if !store.set_notification_keys(&keys, &CFArray::<CFString>::from_CFTypes(&[])) {
		tracing::warn!("asking the dynamic store for network changes failed");
		return;
	}
	let source = store.create_run_loop_source();
	// The mode the run loop below runs in.
	// SAFETY: a CFString constant CoreFoundation defines, set before any code of the process runs
	// and never written; reading it copies the reference only.
	#[allow(unsafe_code)]
	let mode = unsafe { kCFRunLoopDefaultMode };
	// Scheduled before the state is read: a change in between is heard, not lost.
	CFRunLoop::get_current().add_source(&source, mode);
	report(&store);
	CFRunLoop::run_current();
	tracing::warn!("the network watcher's run loop ended");
}

fn changed(store: SCDynamicStore, _keys: CFArray<CFString>, (): &mut ()) {
	report(&store);
}

fn report(store: &SCDynamicStore) {
	super::report(store.get(IPV4).is_some() || store.get(IPV6).is_some());
}
