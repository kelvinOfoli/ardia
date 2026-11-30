#!/usr/bin/env python3
"""The Mac engine tree's parts as Actions artifacts. macOS runners use GitHub's own Actions cache (10 GB a repository,
evicted least-recently-used), which can't hold a Mac tree, so each part is uploaded as an artifact named by its key and
fetched back from any earlier run on the branch.

  artifact_store.py fetch-index --prefix P --kind seed-index|index --dest DIR [--run ID] [--branch main]
                                      the newest index artifact named P-<kind>-<run>-…, from run ID when given; prints
                                      found=true|false and name=
  artifact_store.py fetch-parts --index FILE --parts DIR [--branch main]
                                      every part the index names, each into DIR/<part directory>
  artifact_store.py fetch --name N --dest DIR [--branch main]
                                      the newest unexpired artifact called N from a run on the branch

Only artifacts from trusted runs count: Engine seed or Engine CI runs of this repository (not a fork) on main, started by
a push, a dispatch or the schedule, never by a pull request. Anything a pull request uploads, under any name, is ignored.
GH_TOKEN (actions: read) and GITHUB_REPOSITORY come from the job. Downloads follow GitHub's redirect without the token.
"""

import argparse
import json
import os
import pathlib
import shutil
import sys
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile

API = os.environ.get("GITHUB_API_URL", "https://api.github.com")
REPO = os.environ.get("GITHUB_REPOSITORY", "ardia-browser/ardia")
WORKFLOWS = ["engine-seed.yml", "engine-ci.yml"]
TRUSTED_EVENTS = {"push", "workflow_dispatch", "schedule"}
TRUSTED_PATHS = {f".github/workflows/{w}" for w in WORKFLOWS}
MAX_PAGES = 20
_runs = {}
PART_DIRS = {"overlay": "overlay", "out": "out", "listing": "listing"}


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def token():
    value = os.environ.get("GH_TOKEN", "")
    if not value:
        sys.exit("artifact_store: GH_TOKEN is required")
    return value


def api(path):
    request = urllib.request.Request(f"{API}{path}", headers={
        "Authorization": f"Bearer {token()}", "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28"})
    for attempt in range(4):
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                return json.load(response)
        except urllib.error.HTTPError as error:
            if error.code < 500 or attempt == 3:
                raise
        except urllib.error.URLError:
            if attempt == 3:
                raise


def trusted(run, branch):
    head = (run.get("head_repository") or {}).get("id")
    return (run.get("event") in TRUSTED_EVENTS and run.get("head_branch") == branch and head is not None
            and head == (run.get("repository") or {}).get("id") and run.get("path", "").split("@")[0] in TRUSTED_PATHS)


def trusted_run(run_id, branch):
    if run_id not in _runs:
        _runs[run_id] = api(f"/repos/{REPO}/actions/runs/{run_id}")
    return trusted(_runs[run_id], branch)


def usable(artifact, branch):
    run = artifact.get("workflow_run") or {}
    return not artifact.get("expired") and run.get("id") is not None and trusted_run(run["id"], branch)


def named(name, branch):
    query = urllib.parse.urlencode({"name": name, "per_page": 100})
    found = [a for a in api(f"/repos/{REPO}/actions/artifacts?{query}").get("artifacts", []) if usable(a, branch)]
    return max(found, key=lambda a: a["created_at"]) if found else None


def download(artifact, dest):
    opener = urllib.request.build_opener(NoRedirect)
    request = urllib.request.Request(f"{API}/repos/{REPO}/actions/artifacts/{artifact['id']}/zip", headers={
        "Authorization": f"Bearer {token()}", "Accept": "application/vnd.github+json"})
    try:
        opener.open(request, timeout=60)
        sys.exit(f"artifact_store: {artifact['name']} answered without a redirect")
    except urllib.error.HTTPError as error:
        if error.code not in (301, 302, 303, 307, 308):
            raise
        location = error.headers["Location"]
    dest = pathlib.Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=dest.parent, suffix=".zip") as tmp:
        with urllib.request.urlopen(location, timeout=120) as response:
            shutil.copyfileobj(response, tmp, 1 << 22)
        tmp.flush()
        with zipfile.ZipFile(tmp.name) as archive:
            for member in archive.infolist():
                target = (dest / member.filename).resolve()
                if dest.resolve() not in target.parents and target != dest.resolve():
                    sys.exit(f"artifact_store: {artifact['name']} has an entry outside its folder: {member.filename}")
            archive.extractall(dest)
    print(f"artifact_store: {artifact['name']} ({artifact['size_in_bytes'] / 2**30:.2f} GiB) from run "
          f"{artifact['workflow_run']['id']}", file=sys.stderr)


def fetch(name, dest, branch):
    artifact = named(name, branch)
    if artifact is None:
        sys.exit(f"artifact_store: no unexpired artifact {name} on {branch or 'any branch'}")
    download(artifact, dest)


def trusted_runs(branch):
    runs = []
    for workflow in WORKFLOWS:
        for page in range(1, MAX_PAGES + 1):
            query = urllib.parse.urlencode({"branch": branch, "per_page": 100, "page": page})
            try:
                listed = api(f"/repos/{REPO}/actions/workflows/{workflow}/runs?{query}").get("workflow_runs", [])
            except urllib.error.HTTPError as error:
                if error.code == 404:
                    break
                raise
            for run in listed:
                _runs[run["id"]] = run
                if trusted(run, branch):
                    runs.append((run["created_at"], run["id"]))
            if len(listed) < 100:
                break
    return [i for _, i in sorted(runs, reverse=True)]


def fetch_index(prefix, kind, dest, run, branch):
    stem = f"{prefix}-{kind}-"
    if run:
        if not trusted_run(int(run), branch):
            sys.exit(f"artifact_store: run {run} isn't a trusted run on {branch}")
        runs = [int(run)]
    else:
        runs = trusted_runs(branch)
    for run_id in runs:
        artifacts = api(f"/repos/{REPO}/actions/runs/{run_id}/artifacts?per_page=100").get("artifacts", [])
        matches = [a for a in artifacts if a["name"].startswith(stem) and not a.get("expired")]
        if matches:
            best = max(matches, key=lambda a: a["created_at"])
            download(best, dest)
            print(f"found=true\nname={best['name']}")
            return
    print("found=false\nname=")


def fetch_parts(index_file, parts, branch):
    index = json.loads(pathlib.Path(index_file).read_text())
    for i, key in enumerate(index["base"]["keys"], 1):
        fetch(key, pathlib.Path(parts) / f"base-{i}", branch)
    for part, folder in PART_DIRS.items():
        fetch(index[part]["key"], pathlib.Path(parts) / folder, branch)


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("command", choices=["fetch", "fetch-index", "fetch-parts"])
    p.add_argument("--name")
    p.add_argument("--dest")
    p.add_argument("--prefix")
    p.add_argument("--kind", choices=["seed-index", "index"])
    p.add_argument("--run", default="")
    p.add_argument("--index")
    p.add_argument("--parts")
    p.add_argument("--branch", default="main", choices=["main"])
    a = p.parse_args()
    branch = a.branch
    if a.command == "fetch":
        fetch(a.name, a.dest, branch)
    elif a.command == "fetch-index":
        fetch_index(a.prefix, a.kind, a.dest, a.run, branch)
    else:
        fetch_parts(a.index, a.parts, branch)


if __name__ == "__main__":
    main()
