"""
Builds the Linux `tooweak` of a git revision in a container, for runs on the corpus.

Usage: `python corpus/build.py [REV]`, `HEAD` by default. The files come from `git archive`, so an
uncommitted change is never built; crates download through the corpus proxy. The executable lands in
`corpus/out/tooweak-<commit>`; the script prints its path and SHA-256.
"""

from __future__ import annotations

import hashlib
import subprocess
import sys

from boxes import HERE, LIMITS, ONLINE, Failed, image, proxied

RUST = "rust@sha256:1469a27c125cb5a3aebfa4f4e4665d935b02fb72cc093b2c974b3d740e43f157"
SCRIPT = (
    "mkdir /tmp/src && tar -x -C /tmp/src && cd /tmp/src && cargo build --release --locked -q >&2 "
    "&& cat target/release/tooweak"
)


def main() -> None:
    revision = sys.argv[1] if len(sys.argv) > 1 else "HEAD"
    git = ["git", "-C", str(HERE.parent)]
    commit = subprocess.run(
        [*git, "rev-parse", "--verify", f"{revision}^{{commit}}"], capture_output=True, text=True, check=False
    )
    if commit.returncode:
        sys.exit(f"not a commit: {revision}")
    sha = commit.stdout.strip()
    archive = subprocess.run([*git, "archive", sha], capture_output=True, check=True).stdout
    command = [
        "docker",
        "run",
        "--rm",
        "-i",
        *LIMITS,
        "--user",
        "1000",
        "--memory",
        "4g",
        "--cpus",
        "4",
        *ONLINE,
        "-e",
        "CARGO_HOME=/tmp/cargo",
        "-e",
        "RUSTUP_TOOLCHAIN=1.98.0",
        RUST,
        "sh",
        "-ec",
        SCRIPT,
    ]
    try:
        image()
        with proxied():
            done = subprocess.run(command, input=archive, capture_output=True, check=False)
    except Failed as error:
        sys.exit(str(error))
    if done.returncode or not done.stdout.startswith(b"\x7fELF"):
        sys.exit(f"the build failed: {done.stderr.decode(errors='replace')[-2000:]}")
    out = HERE / "out" / f"tooweak-{sha[:12]}"
    out.parent.mkdir(exist_ok=True)
    out.write_bytes(done.stdout)
    out.chmod(0o755)
    print(out, hashlib.sha256(done.stdout).hexdigest())


if __name__ == "__main__":
    main()
