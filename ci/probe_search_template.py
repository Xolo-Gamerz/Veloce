"""Check the production template with real pinned yt-dlp, no network requests."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
TEMPLATE = (ROOT / "src/providers/search_template.txt").read_text(encoding="utf-8")


def main():
    binary = str(Path(sys.argv[1]).resolve())
    with tempfile.TemporaryDirectory() as tmp:
        metadata = Path(tmp) / "fixture.json"
        for fields in [
            {"title": 'Song "quoted" \u266b', "channel": "Example channel", "uploader": "Example uploader"},
            {"title": "Missing optional fields"},
        ]:
            metadata.write_text(json.dumps({
                "id": "AAAAAAAAAAA",
                "url": "http://127.0.0.1:1/never-requested.m4a",
                "ext": "m4a", "format_id": "140", "protocol": "http",
                "vcodec": "none", "acodec": "mp4a.40.2",
                **fields,
            }), encoding="utf-8")
            base = [binary, "--ignore-config", "--no-plugin-dirs",
                    "--no-remote-components", "--no-cache-dir",
                    "--simulate", "--load-info-json", str(metadata), "--print"]
            proc = subprocess.run(base + [TEMPLATE], capture_output=True, timeout=15)
            assert proc.returncode == 0, proc.stderr
            lines = proc.stdout.splitlines()
            assert len(lines) == 1, lines
            row = json.loads(lines[0])
            assert isinstance(row, dict), row
            assert row["id"] == "AAAAAAAAAAA" and row["title"] == fields["title"], row
            assert set(row) <= {"id", "title", "channel", "uploader"}, row
            for key in ("channel", "uploader"):
                if key in fields:
                    assert row[key] == fields[key], row
            # Demonstrate why the original alternative-field template failed.
            old = subprocess.run(base + ["%(id,title,channel,uploader)j"],
                                 capture_output=True, timeout=15, check=True)
            assert json.loads(old.stdout) == "AAAAAAAAAAA", old.stdout
    print("upstream_catalog_template=PASS object=pass unicode=pass optional_fields=pass old_template_scalar=confirmed", flush=True)


if __name__ == "__main__":
    main()
