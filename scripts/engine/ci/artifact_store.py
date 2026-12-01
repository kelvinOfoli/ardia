#!/usr/bin/env python3
"""The Mac engine tree's parts as Actions artifacts. macOS runners use GitHub's own Actions cache (10 GB a repository,
evicted least-recently-used), which can't hold a Mac tree, so each part is uploaded as an artifact named by its key and
fetched back from any earlier run on the branch.

  artifact_store.py fetch-index --prefix P --kind seed-index|index --dest DIR [--run ID] [--branch main]
                                      the newest trusted index artifact named P-<kind>, from run ID when given; prints
                                      found=true|false and name=. One name lookup plus a run lookup per candidate (at
                                      most 100), so it never walks the run history
  artifact_store.py fetch-parts --index FILE --parts DIR [--branch main]
                                      every part the index names, each into DIR/<part directory>
  artifact_store.py fetch --name N --dest DIR [--branch main]
                                      the newest unexpired artifact called N from a run on the branch

Only artifacts from trusted runs count: Engine seed or Engine CI runs of this repository (not a fork) on main, started by
a push, a dispatch or the schedule, never by a pull request. Anything a pull request uploads, under any name, is ignored.
GH_TOKEN (actions: read) and GITHUB_REPOSITORY come from the job. Downloads follow GitHub's redirect without the token.
"""

import argparse
import concurrent.futures
import json
import os
import pathlib
import shutil
import sys
import tempfile
import threading
import urllib.error
import urllib.parse
import urllib.request
import zipfile

API = os.environ.get("GITHUB_API_URL", "https://api.github.com")
REPO = os.environ.get("GITHUB_REPOSITORY", "ardia-browser/ardia")
WORKFLOWS = ["engine-seed.yml", "engine-ci.yml"]
TRUSTED_EVENTS = {"push", "workflow_dispatch", "schedule"}
TRUSTED_PATHS = {f".github/workflows/{w}" for w in WORKFLOWS}
MAX_CANDIDATES = 100
CHUNK = 64 << 20
STREAMS_PER_FILE = 6
PARALLEL_PARTS = 4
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
    listed = sorted(api(f"/repos/{REPO}/actions/artifacts?{query}").get("artifacts", []),
                    key=lambda a: a["created_at"], reverse=True)
    for artifact in listed[:MAX_CANDIDATES]:
        if usable(artifact, branch):
            return artifact
    return None


class SignedUrl:
    def __init__(self, artifact):
        self.artifact = artifact
        self.lock = threading.Lock()
        self.value = None
        self.generation = 0

    def get(self):
        with self.lock:
            if self.value is None:
                self.value = redirect_location(self.artifact)
                self.generation += 1
            return self.value, self.generation

    def expire(self, generation):
        with self.lock:
            if generation == self.generation:
                self.value = None


def redirect_location(artifact):
    opener = urllib.request.build_opener(NoRedirect)
    request = urllib.request.Request(f"{API}/repos/{REPO}/actions/artifacts/{artifact['id']}/zip", headers={
        "Authorization": f"Bearer {token()}", "Accept": "application/vnd.github+json"})
    try:
        opener.open(request, timeout=60)
        sys.exit(f"artifact_store: {artifact['name']} answered without a redirect")
    except urllib.error.HTTPError as error:
        if error.code not in (301, 302, 303, 307, 308):
            raise
        return error.headers["Location"]


def blob_size(url):
    for attempt in range(4):
        location, generation = url.get()
        request = urllib.request.Request(location, headers={"Range": "bytes=0-0"})
        try:
            with urllib.request.urlopen(request, timeout=60) as response:
                total = (response.headers.get("Content-Range") or "").rpartition("/")[2]
                return int(total) if response.status == 206 and total.isdigit() else None
        except urllib.error.HTTPError as error:
            if error.code not in (401, 403) or attempt == 3:
                raise
            url.expire(generation)


def fetch_range(url, fd, start, end):
    for attempt in range(6):
        location, generation = url.get()
        try:
            request = urllib.request.Request(location, headers={"Range": f"bytes={start}-{end}"})
            with urllib.request.urlopen(request, timeout=120) as response:
                offset = start
                while True:
                    block = response.read(1 << 22)
                    if not block:
                        break
                    os.pwrite(fd, block, offset)
                    offset += len(block)
            if offset != end + 1:
                raise IOError(f"short read: {offset - start} of {end + 1 - start} bytes")
            return
        except urllib.error.HTTPError as error:
            if error.code in (401, 403):
                url.expire(generation)
            elif error.code < 500 or attempt == 5:
                raise
            if attempt == 5:
                raise
        except (urllib.error.URLError, IOError, TimeoutError):
            if attempt == 5:
                raise


def ranged_download(url, tmp):
    size = blob_size(url)
    if size is None:
        location, _ = url.get()
        with urllib.request.urlopen(location, timeout=120) as response:
            shutil.copyfileobj(response, tmp, 1 << 22)
        tmp.flush()
        return
    tmp.truncate(size)
    tmp.flush()
    spans = [(start, min(start + CHUNK, size) - 1) for start in range(0, size, CHUNK)]
    with concurrent.futures.ThreadPoolExecutor(max_workers=STREAMS_PER_FILE) as pool:
        for future in [pool.submit(fetch_range, url, tmp.fileno(), a, b) for a, b in spans]:
            future.result()


def download(artifact, dest):
    dest = pathlib.Path(dest)
    dest.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=dest.parent, suffix=".zip") as tmp:
        ranged_download(SignedUrl(artifact), tmp)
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


def seeded_with_run_suffix(name, branch):
    query = urllib.parse.urlencode({"branch": branch, "per_page": 10})
    for run in api(f"/repos/{REPO}/actions/workflows/engine-seed.yml/runs?{query}").get("workflow_runs", []):
        _runs[run["id"]] = run
        if not trusted(run, branch):
            continue
        artifacts = api(f"/repos/{REPO}/actions/runs/{run['id']}/artifacts?per_page=100").get("artifacts", [])
        found = [a for a in artifacts if a["name"].startswith(name + "-") and not a.get("expired")]
        if found:
            return max(found, key=lambda a: a["created_at"])
    return None


def fetch_index(prefix, kind, dest, run, branch):
    name = f"{prefix}-{kind}"
    if run:
        if not trusted_run(int(run), branch):
            sys.exit(f"artifact_store: run {run} isn't a trusted run on {branch}")
        artifacts = api(f"/repos/{REPO}/actions/runs/{run}/artifacts?per_page=100").get("artifacts", [])
        found = [a for a in artifacts if not a.get("expired") and (a["name"] == name or a["name"].startswith(name + "-"))]
        best = max(found, key=lambda a: a["created_at"]) if found else None
    else:
        best = named(name, branch) or seeded_with_run_suffix(name, branch)
    if best is None:
        print("found=false\nname=")
        return
    download(best, dest)
    print(f"found=true\nname={best['name']}")


def fetch_parts(index_file, parts, branch):
    index = json.loads(pathlib.Path(index_file).read_text())
    jobs = [(key, pathlib.Path(parts) / f"base-{i}") for i, key in enumerate(index["base"]["keys"], 1)]
    jobs += [(index[part]["key"], pathlib.Path(parts) / folder) for part, folder in PART_DIRS.items()]
    with concurrent.futures.ThreadPoolExecutor(max_workers=PARALLEL_PARTS) as pool:
        for future in [pool.submit(fetch, key, dest, branch) for key, dest in jobs]:
            future.result()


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
