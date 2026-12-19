"""Turn the four archive checksums on stdin into the release's Homebrew formula."""
import re
import sys

checksums = {}
versions = set()
for line in sys.stdin:
    match = re.fullmatch(
        r"([0-9a-f]{64})  fft-v(\d+\.\d+\.\d+)-(macos|linux)-(arm64|x86_64)\.tar\.gz",
        line.rstrip(),
    )
    if not match:
        raise SystemExit(f"Unexpected checksum line: {line}")
    digest, version, system, arch = match.groups()
    versions.add(version)
    if (system, arch) in checksums:
        raise SystemExit("Duplicate platform")
    checksums[system, arch] = digest
if len(versions) != 1 or len(checksums) != 4:
    raise SystemExit("Expected all four platforms for one version")

print(f'''class Fft < Formula
  desc "Single-user feed reader"
  homepage "https://github.com/buntec/food-for-thought"
  version "{versions.pop()}"
  license "MIT"''')

for system in ("macos", "linux"):
    print(f"\n  on_{system} do")
    if system == "macos":
        print("    depends_on macos: :sequoia\n")
    for arch, condition in (("arm64", "arm"), ("x86_64", "intel")):
        print(f'''    on_{condition} do
      url "#{{homepage}}/releases/download/v#{{version}}/fft-v#{{version}}-{system}-{arch}.tar.gz"
      sha256 "{checksums[system, arch]}"
    end''')
    print("  end")

print('''
  def install
    bin.install "fft"
    pkgshare.install "LICENSE", "THIRD-PARTY.txt", "COPYRIGHT-library.html"
  end

  test do
    assert_match "fft #{version} (", shell_output("#{bin}/fft --version")
  end
end''')
