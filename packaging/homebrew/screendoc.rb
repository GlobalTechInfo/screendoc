class Screendoc < Formula
  desc "Record your terminal and publish it as GIF, MP4, asciinema cast, and web player"
  homepage "https://github.com/GlobalTechInfo/screendoc"
  # Keep this in sync with the latest release. The release
  # workflow backfills this file on main after every tagged
  # release, so the formula on main is always one release
  # behind the newest tag.
  version "0.5.2"

  livecheck do
    url "https://api.github.com/repos/GlobalTechInfo/screendoc/releases/latest"
    regex(/v?([0-9]+\.[0-9]+\.[0-9]+)/i)
  end

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-apple-darwin.tar.gz"
      sha256 "7a359752b46c3fa248d7e43e6cbc2313f7d8cc6a22cbb05ab1d131724476c2f7"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-apple-darwin.tar.gz"
      sha256 "2b33cf68377c28b8fe06862ec9599a2bc44e7df680fe3300776ad186201e9eb1"
    end
  end

  on_linux do
    if Hardware::CPU.aarch64?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "1642ca2e3930aa23f37fb82a01f81058c3b04f7b7d7f9be47b2d81e9ad29aaa7"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "8bccb59191297fb11cc3d48f1207dc82e3562abdedcc49e0b5239260fe5bd9e1"
    end
  end

  def install
    bin.install "screendoc/screendoc"
  end

  test do
    system "#{bin}/screendoc", "--version"
  end
end
