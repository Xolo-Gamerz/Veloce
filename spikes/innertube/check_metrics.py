"""Reject optional provider adoption if sampled RSS exceeds reserved headroom.

The overall Veloce player limit is 90 MB. A 65 MB provider-only limit
leaves 25 MB for audio, app logic and a future native UI. This is a
provisional headroom target, not proof the combined app will fit.
"""
import argparse
from pathlib import Path
import re

PROVIDER_LIMIT = 65_000_000
EXPECTED = ("init", "fixed", "music-search", "lite-search")


def check(prefix: str, metrics_dir: Path) -> tuple[bool, str]:
    failures = []
    summary = []
    for kind in EXPECTED:
        path = metrics_dir / f"{prefix}-{kind}.txt"
        if not path.is_file():
            failures.append(f"{kind}: no memory measurement recorded")
            continue
        content = path.read_text(encoding="utf-8")
        match = re.search(r"\bpeak_rss_bytes=(\d+)\b", content)
        if match is None:
            failures.append(f"{kind}: invalid memory measurement")
            continue
        peak = int(match.group(1))
        summary.append(f"{kind}={peak / 1e6:.1f} MB")
        if peak <= 0:
            failures.append(f"{kind}: no RSS samples")
        elif peak >= PROVIDER_LIMIT:
            failures.append(f"{kind}: {peak} bytes >= {PROVIDER_LIMIT} byte resolver cap")
    return not failures, "; ".join(summary + failures)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--prefix", required=True, choices=("linux", "windows"))
    args = parser.parse_args()
    ok, report = check(args.prefix, Path("spikes/innertube/metrics"))
    print(f"provider_memory_approved={str(ok).lower()} {report}")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
