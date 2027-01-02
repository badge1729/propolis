"""Package one native release binary with its local marketplace and skill."""

import json
import subprocess
import sys
from pathlib import Path
from zipfile import ZIP_DEFLATED, ZipFile


def package(binary: Path, output: Path) -> None:
    root = Path("plugins/propolis")
    exe = "bin/propolis.exe" if binary.suffix == ".exe" else "bin/propolis"
    name, version = subprocess.check_output([binary.resolve(), "--version"], text=True).split()
    if name != "propolis":
        raise ValueError("Expected a native Propolis executable")
    # Ship only known release files, even when building from a working checkout.
    with ZipFile(output, "w", compression=ZIP_DEFLATED) as bundle:
        for path in ("LICENSE", ".agents/plugins/marketplace.json",
                     ".claude-plugin/marketplace.json", ".cursor-plugin/marketplace.json"):
            bundle.write(path)
        for path in ("skills/propolis/SKILL.md", "README.md", "mark.svg"):
            bundle.write(root / path)
        for path in ("plugin.json", ".claude-plugin/plugin.json", ".cursor-plugin/plugin.json"):
            manifest = json.loads((root / path).read_text(encoding="utf-8"))
            manifest["version"] = version
            bundle.writestr((root / path).as_posix(), json.dumps(manifest, indent=2) + "\n")
        for path, prefix in (("mcp.json", "./"), (".mcp.json", "${CLAUDE_PLUGIN_ROOT}/")):
            config = json.loads((root / path).read_text(encoding="utf-8"))
            config["mcpServers"]["propolis"]["command"] = prefix + exe
            bundle.writestr((root / path).as_posix(), json.dumps(config, indent=2) + "\n")
        bundle.write(binary, root / exe)


if __name__ == "__main__":
    package(Path(sys.argv[1]), Path(sys.argv[2]))
