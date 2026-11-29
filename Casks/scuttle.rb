cask "scuttle" do
  version "0.1.11"
  sha256 "7926df48f6dd53a8dd16584f5fa8867bb0305972e96caf83327adea1d6cf236c"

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
