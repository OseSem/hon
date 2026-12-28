# publish-cask.yml fills in VERSION and SHA256 and pushes this to OseSem/homebrew-tap.
cask "hon-gui" do
  version "VERSION"
  sha256 "SHA256"

  url "https://github.com/OseSem/hon/releases/download/v#{version}/hon-gui-macos.zip"
  name "hon"
  desc "Manga, comic and light novel reader for the desktop"
  homepage "https://github.com/OseSem/hon"

  auto_updates true
  depends_on macos: :big_sur

  app "hon.app"
  binary "#{appdir}/hon.app/Contents/MacOS/hon-gui"

  # hon.app is signed ad hoc, not notarized, so Gatekeeper would block the first start.
  postflight_steps do
    run "/usr/bin/xattr", args: ["-dr", "com.apple.quarantine", "{{appdir}}/hon.app"]
  end
end
