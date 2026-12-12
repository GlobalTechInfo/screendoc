class Screendoc < Formula
  desc "Record your terminal and publish it as GIF, MP4, asciinema cast, and web player"
  homepage "https://github.com/GlobalTechInfo/screendoc"
  # Keep this in sync with the latest release. The release
  # workflow backfills this file on main after every tagged
  # release, so the formula on main is always one release
  # behind the newest tag.
  version "0.5.0"

  livecheck do
    url "https://api.github.com/repos/GlobalTechInfo/screendoc/releases/latest"
    regex(/v?([0-9]+\.[0-9]+\.[0-9]+)/i)
  end

  on_macos do
    if Hardware::CPU.arm?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-apple-darwin.tar.gz"
      sha256 "873bd7b04421949514fa540d956635b476c78ce5f824c5c4352b69bce0f9fa83"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-apple-darwin.tar.gz"
      sha256 "0e699252b732e140ade70e6d09d62bb738c94101302b9af55e5b3dcc681ad8ff"
    end
  end

  on_linux do
    if Hardware::CPU.aarch64?
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-aarch64-unknown-linux-gnu.tar.gz"
      sha256 "220446ebe5df24a7182386b0d88c75bf013ebb1ad5c0cc2cedc70e52907e9305"
    else
      url "https://github.com/GlobalTechInfo/screendoc/releases/download/v#{version}/screendoc-x86_64-unknown-linux-gnu.tar.gz"
      sha256 "fc7c99e09f0ad7379fbab4666aad2ef0229a22a403fdd624a2b2f3b6711aa2fd"
    end
  end

  def install
    bin.install "screendoc"
  end

  test do
    system "#{bin}/screendoc", "--version"
  end
end
