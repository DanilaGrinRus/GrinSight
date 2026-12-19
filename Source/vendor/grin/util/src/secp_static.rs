// Copyright 2021 The Grin Developers
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Globally accessible static instance of secp256k1, to avoid
//! initialization overhead

use crate::secp;
use crate::Mutex;
use rand::thread_rng;
use std::sync::Arc;

lazy_static! {
	/// Static reference to secp instance
	pub static ref SECP256K1:Arc<Mutex<secp::Secp256k1>>
		= Arc::new(Mutex::new(secp::Secp256k1::with_caps(secp::ContextFlag::Commit)));
}

thread_local! {
	static VERIFIER: std::cell::OnceCell<Arc<Mutex<secp::Secp256k1>>> = const { std::cell::OnceCell::new() };
}

/// Give a dedicated GrinSight block verification thread its own context.
/// It is released on thread exit. Other threads still use the shared one.
pub fn init_verification_thread() {
	VERIFIER.with(|slot| {
		slot.get_or_init(|| Arc::new(Mutex::new(secp::Secp256k1::with_caps(secp::ContextFlag::Commit))));
	});
}

/// Randomize the selected instance on every call.
pub fn static_secp_instance() -> Arc<Mutex<secp::Secp256k1>> {
	let instance = VERIFIER.with(|slot| slot.get().unwrap_or(&SECP256K1).clone());
	instance.lock().randomize(&mut thread_rng());
	instance
}

/// Convenient way to generate a commitment to zero.
pub fn commit_to_zero_value() -> secp::pedersen::Commitment {
	secp::pedersen::Commitment::from_vec(vec![0])
}
