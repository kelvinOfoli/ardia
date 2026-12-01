import argparse
import concurrent.futures
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib

REPO = Path(__file__).resolve().parents[2]
PORTABLE = {
    "state": ("ardia-state",),
    "support": ("ardia-engine", "ardia-profile", "ardia-telemetry", "ardia-theme"),
}
VISUAL = {("ardia-ui", "scale"), ("ardia-ui", "shots"), ("gpui_platform", "attached_macos")}
MACOS_TARGETS = {("ardia-engine", "auto_pip_hold")}
MACOS_CASES = {
    ("ardia-state", "ardia_state", "downloads::tests::move_to_trash_only_moves_the_row_and_file_the_user_chose"),
}
SUMMARY = re.compile(
    r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; "
    r"(\d+) measured; (\d+) filtered out;",
    re.MULTILINE,
)


def invoke(command):
    print("+", *(str(part) for part in command[:12]), flush=True)
    subprocess.run(command, check=True, timeout=2400)


def capture(command, show=False):
    result = subprocess.run(command, text=True, stdout=subprocess.PIPE, timeout=2400)
    if show or result.returncode:
        print(result.stdout, end="", flush=True)
    result.check_returncode()
    return result.stdout


def owner(package, target, test):
    if (package, target) in VISUAL:
        return "visual"
    if package == "ardia-app" and test and test.startswith("race_lab::"):
        return "macos-race"
    if (package, target) in MACOS_TARGETS or (package, target, test) in MACOS_CASES or test == "@harness":
        return "macos"
    if test:
        for lane, packages in PORTABLE.items():
            if package in packages:
                return lane
    return "macos"


def inventory(binary, ignored=False):
    args = ["--list", "--format", "terse", "--color", "never"]
    if ignored:
        args.append("--ignored")
    lines = capture([binary, *args]).splitlines()
    if any(line.endswith(": benchmark") for line in lines):
        raise ValueError(f"{binary}: benchmarks need a separate test selection")
    return {line.removesuffix(": test") for line in lines if line.endswith(": test")}


def run_target(binary):
    package = os.environ["CARGO_PKG_NAME"]
    target = Path(binary).name.rsplit("-", 1)[0]
    lane = os.environ["GPUI_TEST_LANE"]
    with open("Cargo.toml", "rb") as manifest:
        custom = {
            test["name"] for test in tomllib.load(manifest).get("test", [])
            if test.get("harness") is False
        }
    key = f"{package}/{target}"
    if target in custom:
        cases, ignored = {"@harness"}, set()
    else:
        cases, ignored = inventory(binary), inventory(binary, ignored=True)
    selected = {case for case in cases if owner(package, target, case) == lane}
    completed = selected - ignored
    if selected:
        if target in custom:
            invoke([binary])
        else:
            args = ["--format", "pretty", "--color", "never"]
            skipped = cases - selected
            if len(selected) < len(skipped):
                args += ["--exact", *sorted(selected)]
            elif skipped:
                args += ["--exact", *(arg for case in sorted(skipped) for arg in ("--skip", case))]
            log = capture([binary, *args], show=True)
            expected = (len(completed), 0, len(selected & ignored), 0, len(skipped))
            actual = [tuple(map(int, match)) for match in SUMMARY.findall(log)]
            if actual != [expected]:
                raise ValueError(f"{key}: expected libtest summary {expected}, got {actual}")
    record = {
        "expected": [f"{key}/{case}" for case in sorted(cases - ignored)],
        "ignored": [f"{key}/{case}" for case in sorted(ignored)],
        "passed": [f"{key}/{case}" for case in sorted(completed)],
    }
    path = Path(os.environ["GPUI_TEST_REPORTS"]) / f"{lane}-{package}-{target}.json"
    with path.open("x") as output:
        json.dump(record, output)


def cargo_command(lane):
    with (REPO / "Cargo.toml").open("rb") as manifest:
        packages = [Path(member).name for member in tomllib.load(manifest)["workspace"]["members"]
                    if Path(member).parts[0] == "crates"]
    targets = ["--lib"] if lane == "macos-race" else ["--bins", "--tests"]
    if lane == "visual":
        packages = ["ardia-ui"]
        targets = ["--test", "scale", "--test", "shots"]
    elif lane in PORTABLE:
        packages = PORTABLE[lane]
    flags = [arg for package in packages for arg in ("-p", package)]
    for package in packages:
        if package in {"ardia-state", "ardia-theme"}:
            flags += ["--features", f"{package}/test-hooks"]
    return ["cargo", "test", "--locked", "--no-fail-fast", *flags], targets


def run_lane(lane, scratch, config):
    flags, targets = cargo_command(lane)
    env = {**os.environ, "GPUI_TEST_LANE": lane, "GPUI_TEST_REPORTS": str(scratch)}
    command = [*flags, *targets, "--config", config]
    subprocess.run(command, check=True, timeout=2400, env=env)
    if lane == "visual":
        subprocess.run(
            ["cargo", "test", "--locked", "-p", "gpui_platform", "--test", "attached_macos",
             "--config", config],
            check=True, timeout=2400, env=env,
        )


def run_workflow(lane, output):
    host = re.search(r"^host: (.+)$", capture(["rustc", "-vV"]), re.MULTILINE).group(1)
    os_suffix = "-apple-darwin" if lane in {"macos", "visual"} else "-unknown-linux-gnu"
    if not host.endswith(os_suffix):
        raise ValueError(f"{lane} requires a host ending in {os_suffix}, got {host}")
    runner = json.dumps([sys.executable, str(Path(__file__).resolve()), "target"])
    config = f"target.{host}.runner={runner}"
    doctests = 0
    ignored_doctests = 0
    with tempfile.TemporaryDirectory(prefix="gpui-tests-") as directory:
        scratch = Path(directory)
        if lane == "macos":
            command, targets = cargo_command(lane)
            compiled = capture([*command, *targets, "--no-run", "--message-format=json-render-diagnostics"])
            app_builds = [
                message for message in map(json.loads, compiled.splitlines())
                if message["reason"] == "build-script-executed"
                and ("/ardia-app#" in message["package_id"] or "#ardia-app@" in message["package_id"])
            ]
            if not app_builds or any("translate_shim" not in build["cfgs"] for build in app_builds):
                raise ValueError("ardia-app must build and link the translation shim on macOS")
            print("==> the translation shim is built and linked", flush=True)
            with concurrent.futures.ThreadPoolExecutor(max_workers=2) as workers:
                race = workers.submit(run_lane, "macos-race", scratch, config)
                run_lane(lane, scratch, config)
                race.result()
            log = capture([*command, "--doc"], show=True)
            results = [tuple(map(int, match)) for match in SUMMARY.findall(log)]
            doctests = sum(result[0] for result in results)
            ignored_doctests = sum(result[2] for result in results)
        else:
            run_lane(lane, scratch, config)
        records = [json.loads(path.read_text()) for path in scratch.glob("*.json")]
    report = {
        field: sorted({name for record in records for name in record[field]})
        for field in ("expected", "ignored", "passed")
    }
    report.update(doctests=doctests, ignored_doctests=ignored_doctests)
    if not report["passed"]:
        raise ValueError(f"{lane}: no tests passed")
    print(f"==> {lane}: {len(report['passed'])} passed, {len(report['ignored'])} listed as ignored, "
          f"{doctests} doctests passed, {ignored_doctests} doctests ignored", flush=True)
    output.write_text(json.dumps(report, indent=2) + "\n")


def verify(directory):
    reports = {lane: json.loads((directory / f"{lane}.json").read_text())
               for lane in ("macos", "visual", *PORTABLE)}
    macos = reports["macos"]
    visual = reports["visual"]
    visual_harnesses = {f"{package}/{target}/@harness" for package, target in VISUAL}
    native = set(macos["expected"]) | set(visual["expected"]) | visual_harnesses
    required = native | {test for lane in PORTABLE for test in reports[lane]["expected"]
                         if not test.endswith("/@harness")}
    passed = set()
    for lane, report in reports.items():
        results = set(report["passed"])
        overlap = results & passed
        if overlap:
            raise ValueError(f"{lane}: duplicate results: {sorted(overlap)}")
        passed |= results
        print(f"{lane}: {len(results)} test and harness results, {report['doctests']} doctests")
    if required != passed:
        raise ValueError(f"missing: {sorted(required - passed)}; unexpected: {sorted(passed - required)}")
    doctests = macos["doctests"]
    ignored = {test for report in reports.values() for test in report["ignored"]}
    ignored_doctests = macos["ignored_doctests"]
    print(f"Coverage: {len(passed) + doctests}/{len(required) + doctests} passed, "
          f"{len(ignored) + ignored_doctests} ignored by the tests")
    offloaded = len(
        native & {test for lane in PORTABLE for test in reports[lane]["passed"]}
    )
    print(f"macOS inventory: {len(native) + doctests}; run on Linux: {offloaded}")


def main():
    parser = argparse.ArgumentParser()
    subparsers = parser.add_subparsers(dest="command", required=True)
    target = subparsers.add_parser("target")
    target.add_argument("binary")
    run = subparsers.add_parser("run")
    run.add_argument("lane", choices=("macos", "visual", *PORTABLE))
    run.add_argument("report", type=Path)
    coverage = subparsers.add_parser("verify")
    coverage.add_argument("directory", type=Path)
    args = parser.parse_args()
    if args.command == "target":
        run_target(args.binary)
    elif args.command == "run":
        os.chdir(REPO)
        run_workflow(args.lane, args.report.resolve())
    else:
        verify(args.directory)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(f"GPUI tests: {error}")
