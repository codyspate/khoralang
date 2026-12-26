//! Every integration test in this crate, in one binary.
//!
//! Each file in `tests/` used to be its own executable, and each of those
//! linked the front end and all of LLVM again: sixty-eight static links, 5.5 GB
//! of near-identical binaries, for one crate's tests. They are modules of one
//! binary now, which is why `autotests = false` is in `Cargo.toml`.
//!
//! Filtering still selects a file, because a file is still a module:
//!
//!     cargo test -p khora-codegen-llvm --features llvm --test suite -- arithmetic::
//!
//! **A new test file is not discovered.** Add it below; nothing else looks.
//!
//! # What is deliberately *not* here
//!
//! `debugging.rs`, `portability.rs` and `targets.rs` set `KHORA_TARGET` or
//! `KHORA_EMIT_LLVM` with `std::env::set_var`, and the environment belongs to
//! the process, not the test. Each of those files already takes a lock against
//! its own tests; what a lock cannot do is stop the sixty-five modules here
//! from reading a variable while it is set. Being separate binaries is what
//! kept them apart, and it was load-bearing: consolidating them made a Linux
//! build select `socket_windows.kh` and fail to link `WSAStartup`, in fifteen
//! tests that never mention a target. They stay separate binaries, declared in
//! `Cargo.toml`.

// Gated like every module that calls it. Each test file below carries
// `#![cfg(feature = "llvm")]`, so without the feature this binary is empty and
// the harness has no callers -- four dead-code warnings, and `-D warnings`
// makes that a failed build. Only CI builds the no-backend configuration,
// which is why it stayed broken.
#[cfg(feature = "llvm")]
mod harness;

mod acquire_cancel;
mod agreement;
mod argleak;
mod arithmetic;
mod arrays;
mod backtick;
mod benching;
mod cancel_everywhere;
mod catch_arms;
mod catch_rest;
mod channels;
mod chars;
mod claims;
mod combinators;
mod compile;
mod concat_chain;
mod connect_cancel;
mod containment;
mod conformance;
mod config;
mod crypto;
mod db;
mod decimal;
mod derive;
mod descriptors;
mod effects;
mod emission;
mod env;
mod errors;
mod exporting;
mod fiber_combinators;
mod fibers;
mod function_values;
mod files;
mod fixed;
mod flow;
mod for_collections;
mod foreign;
mod fs;
mod handoff;
mod hashmap;
mod http_client;
mod http_deadline;
mod http_accept;
mod http_bodiless;
mod http_headers;
mod http_layers;
mod http_refusals;
mod http_slow_clients;
mod http_stopping;
mod http_stream;
mod http;
mod interpolation;
mod late_raise_merge;
mod json;
mod labeled_args;
mod list_elements;
mod load;
mod long_inputs;
mod logging;
mod main_overflow;
mod numerics;
mod match_arms;
mod matching;
mod modules;
mod mutation;
mod namesakes;
mod net_cancel;
mod netbind;
mod newtypes;
mod nursery_bound;
mod packages;
mod permissions;
mod pg_deadline;
mod phases;
mod postgres;
mod process_cancel;
mod process;
mod profiles;
mod prometheus;
mod random;
mod raw_catch;
mod raised;
mod records;
mod redaction;
mod reference;
mod regions;
mod reproducible;
mod resilience;
mod reuse;
mod saving;
mod schedules;
mod schema;
mod string_hash;
mod shared;
mod sharing;
mod server_cancel;
mod sleeping;
mod sockets;
mod spike;
mod stdin;
mod strings;
mod testing;
mod text;
mod time;
mod tls_cancel;
mod tls;
mod trace;
mod tracing;
mod traps_in_a_server;
mod tuples;
mod undetermined;
mod vector;
mod with_data;
