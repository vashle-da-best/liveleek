"""Makes assets/benchmark, what the runtime's benchmark mode flies with.

    python -I tools/benchmark-assets.py <pack> <xinput1_4.dll> <zones.json> <out> [--no-warm-lap]

<pack>    the built script hook: shvi_core.dll, natives/<build>.json, plugins/benchmark_flyover.asi
<zones>   the route: {"<zone>": {"SCENARIO_SECONDS": "60", "FLIGHT_...": "...", "_path": "<csv>"}}, in flying order
<out>     a folder that does not exist yet; put its content at <install>/assets/benchmark

benchmark.json lists every other file with its size and SHA-256: the runtime uses no file it does not list
(apps/larp/src/benchmark.rs, `Route`).
"""
import hashlib
import json
import sys
from pathlib import Path

NAMES = {
    "island-road": "Island road",
    "downtown": "Downtown",
    "coast": "Coast",
    "port-road": "Port road",
    "house": "House",
    "fast-drive": "Fast drive",
}
CREDIT = (
    "Based on rbench by PoolBoyVI and the rbench contributors. Flight and route by the VIrage Team. "
    "Script hook by the ScriptHook VI contributors. Liveleek's edit is not an official rbench version, "
    "and its results are not comparable with rbench's."
)


def build(pack: Path, proxy: Path, zones: Path, warm_lap: bool) -> dict[str, bytes]:
    files = {
        "hook/xinput1_4.dll": proxy.read_bytes(),
        "hook/shvi/shvi_core.dll": (pack / "shvi_core.dll").read_bytes(),
        "hook/shvi/plugins/benchmark_flyover.asi": (pack / "plugins/benchmark_flyover.asi").read_bytes(),
    }
    natives = sorted((pack / "natives").glob("*.json"))
    if not natives:
        sys.exit("no natives/*.json in the pack")
    for table in natives:
        files[f"hook/shvi/natives/{table.name}"] = table.read_bytes()
    route = []
    for key, settings in json.loads(zones.read_text(encoding="utf-8")).items():
        zone = {"name": NAMES.get(key, key), "seconds": float(settings["SCENARIO_SECONDS"])}
        zone["settings"] = {k: str(v) for k, v in settings.items() if k not in ("SCENARIO_SECONDS", "_path")}
        if "_path" in settings:
            zone["path"] = f"paths/{key}.csv"
            files[zone["path"]] = settings["_path"].replace("\r\n", "\n").encode("ascii")
        route.append(zone)
    listed = [
        {"path": path, "bytes": len(data), "sha256": hashlib.sha256(data).hexdigest()}
        for path, data in sorted(files.items())
    ]
    top = {
        "format": "liveleek-benchmark-route-1",
        "warm_lap": warm_lap,
        "credit": CREDIT,
        "zones": route,
        "files": listed,
    }
    files["benchmark.json"] = (json.dumps(top, indent=1) + "\n").encode("ascii")
    return files


def main() -> None:
    args = [a for a in sys.argv[1:] if a != "--no-warm-lap"]
    if len(args) != 4:
        sys.exit(__doc__)
    pack, proxy, zones, out = map(Path, args)
    if out.exists():
        sys.exit(f"{out} exists")
    for path, data in build(pack, proxy, zones, "--no-warm-lap" not in sys.argv).items():
        to = out / path
        to.parent.mkdir(parents=True, exist_ok=True)
        to.write_bytes(data)
        print(f"{len(data):>9}  {path}")


if __name__ == "__main__":
    main()
