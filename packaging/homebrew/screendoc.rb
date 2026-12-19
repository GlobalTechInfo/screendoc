class Screendoc < Formula
  desc "Record your terminal and publish it as GIF, MP4, asciinema cast, and web player"
  homepage "https://github.com/GlobalTechInfo/screendoc"
  # Keep this in sync with the latest release. The release
  # workflow backfills this file on main after every tagged
  # release, so the formula on main is always one release
  # behind the newest tag.
  version "0.6.0"

  livecheck do
    url :stable
    strategy :github_latest
  end

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-apple-darwin.tar.gz"
      sha256 "b13c7cb1c6797b0bfab4faef53fe61103101332367fadec1480e9090d2982945"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-apple-darwin.tar.gz"
      sha256 "795a06312096bcf122a02ef1f94a9397f217fe88ba43f2faf870923599b3962f"
    end
  end

  on_linux do
    if Hardware::CPU.arm?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "f1f7ac8977de3c4e3af44c36101726e036a7d87f88fe30b6b98202e3d1fa9874"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "2b7ec94640d5cc977b074c1231b1fe8d7ac23784f6bb62a0fdad2577859ecbc3"
    end
  end

  def install
    bin.install "screendoc"
  end

  test do
    system "#{bin}/screendoc", "--version"
  end
end
