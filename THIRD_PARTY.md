# Third-party software

LogiFlowLite is distributed under the MIT License. Its Rust dependencies are
recorded exactly in `Cargo.lock` and retain their own licenses. The primary
runtime crates are `hidapi`, `objc2`, `windows-sys`, `aes-gcm`, `serde`, `clap`, `zip`, `image`,
`chrono`, `uuid`, `fs2`, and their transitive dependencies.

Release builds are produced from the locked dependency graph. Source and
license links for every crate are available through the crates.io package
metadata referenced by `Cargo.lock`. The bundled macOS clipboard helper is
part of LogiFlowLite and is covered by the repository MIT License.
