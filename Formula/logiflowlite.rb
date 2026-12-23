class Logiflowlite < Formula
  desc "Switch Logitech devices and share the clipboard across computers"
  homepage "https://github.com/zanderzhng/logiflowlite"
  url "https://github.com/zanderzhng/logiflowlite.git",
      tag:      "v0.1.2",
      revision: "d2e1b7149a09be69f026bfe2682be1ba21f9a5ca"
  version "0.1.2"
  license "MIT"

  depends_on "rust" => :build
  depends_on :macos

  def install
    system "cargo", "build", "--release", "--locked", "--bin", "logiflowlite"
    bin.install "target/release/logiflowlite"
    system "./scripts/sign-macos.sh", bin/"logiflowlite"
    pkgshare.install "config.example.json"
  end

  service do
    run [opt_bin/"logiflowlite", "run"]
    keep_alive true
    process_type :interactive
  end

  test do
    assert_match version.to_s, shell_output("#{bin}/logiflowlite --version")
  end
end
