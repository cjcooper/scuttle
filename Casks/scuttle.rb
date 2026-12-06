cask "scuttle" do
  version "0.1.13"
  sha256 "0088ab00c55cc6dbc59ce2470ba640c3c767682940b116b8a4b92a2d30cc3ecf"

  url "https://github.com/cjcooper/scuttle/releases/download/v#{version}/Scuttle_#{version}_aarch64.dmg"
  name "Scuttle"
  desc "Menu bar controller for Colima, Docker and similar container runtimes"
  homepage "https://github.com/cjcooper/scuttle"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on arch: :arm64
  depends_on :macos

  app "Scuttle.app"

  uninstall launchctl: "Scuttle",
            quit:      "com.it-problems.scuttle"

  zap trash: [
    "~/Library/Application Support/com.it-problems.scuttle",
    "~/Library/Caches/com.it-problems.scuttle",
    "~/Library/LaunchAgents/Scuttle.plist",
    "~/Library/Preferences/com.it-problems.scuttle.plist",
    "~/Library/Saved Application State/com.it-problems.scuttle.savedState",
    "~/Library/WebKit/com.it-problems.scuttle",
  ]

  caveats <<~EOS
    Scuttle drives the docker CLI and needs a container runtime. For example:
      brew install colima docker
  EOS
end
