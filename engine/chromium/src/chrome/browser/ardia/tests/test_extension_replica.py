import pathlib
import shutil
import subprocess
import tempfile
import unittest


TESTS = pathlib.Path(__file__).resolve().parent
ROOT = TESTS.parent
STUBS = TESTS / "extension_replica"
SHARED_STUBS = TESTS / "cookies_import"
SOURCES = [ROOT / "ac_extension_alarms.cc", ROOT / "ac_extension_storage.cc"]


class ExtensionReplicaTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("clang++"), "clang++ is required")
    def test_alarm_persistence_and_sync_write_quota(self):
        with tempfile.TemporaryDirectory(prefix="ardia-extension-replica-") as directory:
            executable = pathlib.Path(directory) / "extension-replica"
            compiled = subprocess.run([
                "clang++", "-std=c++20", "-Wall", "-Wextra", "-Werror", "-g",
                "-fsanitize=address,undefined", "-fno-sanitize-recover=undefined", "-fno-omit-frame-pointer",
                "-I", str(STUBS), "-I", str(SHARED_STUBS), "-I", str(ROOT.parents[2]),
                *map(str, SOURCES), str(STUBS / "scenarios.cc"), "-o", str(executable),
            ], capture_output=True, text=True, timeout=180)
            self.assertEqual(compiled.returncode, 0, compiled.stderr)
            result = subprocess.run([str(executable)], capture_output=True, text=True, timeout=60)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("extension replica scenarios passed", result.stdout)


if __name__ == "__main__":
    unittest.main()
