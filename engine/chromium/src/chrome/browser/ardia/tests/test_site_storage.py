import pathlib
import shutil
import subprocess
import tempfile
import unittest


TESTS = pathlib.Path(__file__).resolve().parent
ROOT = TESTS.parent
STUBS = TESTS / "site_storage"
SHARED_STUBS = TESTS / "cookies_import"
SOURCES = [ROOT / "ac_local_storage.cc", ROOT / "ac_browsing_data.cc", ROOT / "ac_site_data_clear.cc", ROOT / "ac_registrable_domains.cc"]


class SiteStorageTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("clang++"), "clang++ is required")
    def test_carried_storage_stops_at_a_clear_and_hosts_resolve_in_any_case(self):
        with tempfile.TemporaryDirectory(prefix="ardia-site-storage-") as directory:
            executable = pathlib.Path(directory) / "site-storage"
            compiled = subprocess.run([
                "clang++", "-std=c++20", "-Wall", "-Wextra", "-Werror", "-g",
                "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-fno-omit-frame-pointer",
                "-I", str(STUBS), "-I", str(SHARED_STUBS), "-I", str(ROOT.parents[2]),
                *map(str, SOURCES), str(STUBS / "scenarios.cc"), "-o", str(executable),
            ], capture_output=True, text=True, timeout=180)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            result = subprocess.run([str(executable)], capture_output=True, text=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("site storage scenarios passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
