//! What this crate depends on comes into the desktop app, with its licence and its size (ADR-0023).

use std::collections::BTreeSet;

use opentag_testkit::guard::Packages;

const ALLOWED: &str = "
    fs4 rustix linux-raw-sys errno bitflags
    getrandom libc cfg-if r-efi wasip2 wit-bindgen
    windows-sys windows-link
    serde serde_core serde_derive proc-macro2 quote syn unicode-ident
    serde_json itoa memchr zmij indexmap equivalent hashbrown foldhash allocator-api2";

/// With the feature `https`, which the engine and the app both use.
const HTTPS: &str = "
    ureq ureq-proto utf8-zero http httparse bytes percent-encoding base64 log
    rustls rustls-pki-types rustls-webpki ring untrusted once_cell subtle zeroize zeroize_derive
    rustls-native-certs openssl-probe schannel
    security-framework security-framework-sys core-foundation core-foundation-sys
    wasi windows-targets windows_aarch64_gnullvm windows_aarch64_msvc windows_i686_gnu windows_i686_gnullvm
    windows_i686_msvc windows_x86_64_gnu windows_x86_64_gnullvm windows_x86_64_msvc";

#[test]
fn it_is_built_from_little() {
    let packages = Packages::read();
    let allowed: BTreeSet<_> = [ALLOWED, HTTPS].iter().flat_map(|names| names.split_whitespace()).collect();
    let more: Vec<_> =
        packages.built_from("opentag-shared").into_iter().filter(|name| !allowed.contains(name)).collect();
    assert!(more.is_empty(), "opentag-shared now also brings {more:?} into the desktop app: does it have to?");
}
