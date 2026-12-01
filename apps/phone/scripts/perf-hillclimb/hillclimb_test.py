import importlib.util
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("hillclimb", HERE / "hillclimb.py")
hillclimb = importlib.util.module_from_spec(spec)
spec.loader.exec_module(hillclimb)
FFMPEG = shutil.which("ffmpeg")


PATTERNS = {
    "page": "if(mod(floor(X/3)+floor(Y/6),2),40,220)",
    "other-page": "if(mod(floor(X/5),2),30,230)",
    "wash": "100+100*X/W",
}


def make_video(folder, colours, size="402x874", rate=10):
    parts = []
    for index, colour in enumerate(colours):
        clip = folder / f"part{index}.mp4"
        source = f"color=c=white:s={size}:r={rate}:d=1,format=gray,geq=lum='{PATTERNS[colour]}'" if colour in PATTERNS else f"color=c={colour}:s={size}:r={rate}:d=1"
        subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "lavfi", "-i", source,
                        "-c:v", "libx264", "-pix_fmt", "yuv420p", "-bf", "0", str(clip)], check=True)
        parts.append(clip)
    listing = folder / "parts.txt"
    listing.write_text("".join(f"file '{clip}'\n" for clip in parts))
    video = folder / "video.mp4"
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-f", "concat", "-safe", "0", "-i", str(listing), "-c", "copy", str(video)], check=True)
    return video


def shimmed_ffmpeg(folder, behaviour):
    real = FFMPEG
    shim = folder / "bin" / "ffmpeg"
    shim.parent.mkdir()
    shim.write_text(f"""#!{sys.executable}
import re, subprocess, sys
result = subprocess.run([{real!r}] + sys.argv[1:])
behaviour = {behaviour!r}
if behaviour == "fail":
    sys.exit(1)
if behaviour == "drop-level":
    for arg in sys.argv:
        found = re.search(r"file=(\\S+)$", arg)
        if found:
            lines = open(found.group(1)).read().splitlines(True)
            heads = [index for index, line in enumerate(lines) if line.startswith("frame:")]
            cut = heads[1]
            del lines[cut:heads[2]]
            open(found.group(1), "w").write("".join(lines))
sys.exit(result.returncode)
""")
    shim.chmod(0o755)
    return shim.parent


@unittest.skipUnless(FFMPEG, "ffmpeg isn't installed, so the decode checks can't run here")
class FrameDecode(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        self.video = make_video(self.folder, ["white", "white", "black"])
        self.path = os.environ["PATH"]

    def tearDown(self):
        os.environ["PATH"] = self.path
        shutil.rmtree(self.folder, ignore_errors=True)

    def test_every_frame_gets_its_change_level(self):
        rows, _ = hillclimb.frame_rows(self.video, size=hillclimb.IOS_POINTS, levels=hillclimb.IOS_STILL_LEVELS)
        self.assertEqual(len(rows), 30)
        self.assertTrue(all(row[2] is not None for row in rows[1:]))
        moved = [index for index, row in enumerate(rows) if (row[2] or 0) >= hillclimb.IOS_MOVED_POINTS]
        self.assertEqual(moved, [20])

    def test_a_failed_thumbnail_pass_is_refused(self):
        os.environ["PATH"] = f"{shimmed_ffmpeg(self.folder, 'fail')}:{self.path}"
        with self.assertRaisesRegex(RuntimeError, "thumbnail pass"):
            hillclimb.thumbnails(self.video)

    def test_a_failed_decode_is_refused_rather_than_used_in_part(self):
        os.environ["PATH"] = f"{shimmed_ffmpeg(self.folder, 'fail')}:{self.path}"
        with self.assertRaises(RuntimeError):
            hillclimb.frame_rows(self.video, size=hillclimb.IOS_POINTS, levels=hillclimb.IOS_STILL_LEVELS)

    def test_a_frame_without_a_change_level_is_refused_rather_than_read_as_still(self):
        os.environ["PATH"] = f"{shimmed_ffmpeg(self.folder, 'drop-level')}:{self.path}"
        with self.assertRaisesRegex(RuntimeError, "no change level"):
            hillclimb.frame_rows(self.video, size=hillclimb.IOS_POINTS, levels=hillclimb.IOS_STILL_LEVELS)


@unittest.skipUnless(FFMPEG, "ffmpeg isn't installed, so the usable-page checks can't run here")
class UsablePage(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))

    def tearDown(self):
        shutil.rmtree(self.folder, ignore_errors=True)

    def measure(self, colours, entries, end):
        video = make_video(self.folder, colours, size="402x874", rate=10)
        images = hillclimb.thumbnails(video)
        times = [index / 10 for index in range(len(images))]
        return hillclimb.usable_page(entries, times, images, end)

    def test_a_placeholder_that_gives_way_counts_from_the_final_page(self):
        found = self.measure(["white", "gray", "page"], [{"kind": "launch", "rec_s": 0.0}], 3.0)
        self.assertEqual(found[0]["usable_ms"], 2000)

    def test_a_page_that_changes_again_before_the_next_input_is_judged_by_the_final_page(self):
        found = self.measure(["white", "page", "other-page", "other-page"], [{"kind": "launch", "rec_s": 0.0}, {"kind": "tap", "rec_s": 3.9}], 4.0)
        self.assertEqual(found[0]["usable_ms"], 2000)

    def test_a_wash_or_title_card_that_holds_until_the_end_is_no_usable_page(self):
        found = self.measure(["white", "wash", "wash"], [{"kind": "launch", "rec_s": 0.0}], 3.0)
        self.assertIsNone(found[0]["usable_ms"])
        self.assertLess(found[0]["page_detail"], hillclimb.USABLE_MIN_DETAIL)

    def test_a_final_blank_page_never_counts(self):
        found = self.measure(["page", "white", "white"], [{"kind": "launch", "rec_s": 0.0}], 3.0)
        self.assertIsNone(found[0]["usable_ms"])

    def test_a_last_page_that_arrives_just_before_the_recording_ends_has_no_usable_time(self):
        found = self.measure(["white", "gray", "page"], [{"kind": "launch", "rec_s": 0.0}], 2.2)
        self.assertIsNone(found[0]["usable_ms"])
        self.assertIn("end of the recording", found[0]["usable_note"])

    def test_the_last_frame_of_the_recording_is_part_of_the_last_input(self):
        video = make_video(self.folder, ["white", "page", "page"], size="402x874", rate=10)
        images = hillclimb.thumbnails(video)
        images[-1] = bytes(len(images[-1]))
        times = [index / 10 for index in range(len(images))]
        found = hillclimb.usable_page([{"kind": "launch", "rec_s": 0.0}], times, images, times[-1])
        self.assertIsNone(found[0]["usable_ms"])

    def test_a_page_still_changing_at_the_next_input_has_no_usable_time(self):
        found = self.measure(["white", "gray", "page"], [{"kind": "launch", "rec_s": 0.0}, {"kind": "tap", "rec_s": 2.3}], 3.0)
        self.assertIsNone(found[0]["usable_ms"])


class Inputs(unittest.TestCase):
    def test_motion_that_stops_before_the_release_leaves_nothing_after_it(self):
        found = hillclimb.interactions_from([{"kind": "touch down", "rec_s": 1.0, "release_s": 1.3}], [1.05, 1.1], 3.0)
        self.assertEqual(found[0]["after_release_ms"], 0)
        self.assertEqual(found[0]["held_ms"], 300)

    def test_motion_after_a_pause_in_a_held_drag_is_counted_from_the_release(self):
        found = hillclimb.interactions_from([{"kind": "touch down", "rec_s": 1.0, "release_s": 2.0}], [1.1, 1.9, 2.05, 2.2], 4.0)
        self.assertEqual(found[0]["after_release_ms"], 200)

    def test_motion_that_runs_on_after_the_release_is_counted_from_it(self):
        found = hillclimb.interactions_from([{"kind": "touch down", "rec_s": 1.0, "release_s": 1.3}], [1.05, 1.2, 1.5], 3.0)
        self.assertEqual(found[0]["after_release_ms"], 200)


class ClockFlashes(unittest.TestCase):
    def test_two_flashes_on_a_still_screen_stay_two_however_few_frames_lie_between(self):
        clock = [[0.0, "a", None], [3.517, "b", 143], [5.73, "c", 36], [8.51, "d", 241], [8.527, "e", 566], [8.545, "f", 554]]
        self.assertEqual(hillclimb.clock_flips(clock), [1, 2, 3])

    def test_a_change_spread_over_neighbouring_frames_is_one_flip(self):
        clock = [[0.0, "a", None], [1.0, "b", 90], [1.017, "c", 60], [1.033, "d", 20], [2.5, "e", 80]]
        self.assertEqual(hillclimb.clock_flips(clock), [1, 4])

    def test_a_restart_starts_a_new_flip_even_when_its_stamp_lands_close(self):
        clock = [[0.0, "a", None], [2.0, "b", 90], [2.05, "c", 0], [1.98, "d", 70]]
        self.assertEqual(hillclimb.clock_flips(clock), [1, 3])


class Seams(unittest.TestCase):
    def test_runs_that_overlap_within_the_flashes_uncertainty_are_laid_end_to_end(self):
        placed, notes = hillclimb.close_seams([(0, 0.0, 9.623), (1, 9.59, 20.0)], {0: (100.0, 0.0), 1: (100.0, 0.0)})
        self.assertAlmostEqual(hillclimb.placed_at(placed[1], 9.59) - hillclimb.placed_at(placed[0], 9.623), 0.001, places=6)
        self.assertEqual(len(notes), 1)

    def test_runs_that_overlap_beyond_it_are_refused(self):
        with self.assertRaisesRegex(ValueError, "over the run before it"):
            hillclimb.close_seams([(0, 0.0, 10.255), (1, 8.29, 20.0)], {0: (100.0, 0.0), 1: (100.0, 0.0)})

    def test_runs_with_a_gap_keep_their_own_places(self):
        placed, notes = hillclimb.close_seams([(0, 0.0, 10.255), (1, 8.29, 20.0)], {0: (100.0, 0.0), 1: (102.0, 0.0)})
        self.assertEqual(placed, {0: (100.0, 0.0), 1: (102.0, 0.0)})
        self.assertEqual(notes, [])


class Drift(unittest.TestCase):
    def test_a_recorder_clock_that_drifts_is_corrected_between_the_flashes(self):
        flashes = [(3.583, 1000.0 + 3.583), (5.583, 1000.0 + 5.583), (18.272, 1000.0 + 18.272 * 1.018), (20.282, 1000.0 + 20.282 * 1.018)]
        base, rate, residual = hillclimb.place_run(flashes)
        self.assertLess(residual, 0.05)
        self.assertAlmostEqual(hillclimb.placed_at((base, rate), 12.0), 1000.0 + 12.0 * (1 + 0.018 * (12.0 - 4.583) / 12.0) , delta=0.06)

    def test_two_close_flashes_set_no_drift(self):
        base, rate, residual = hillclimb.place_run([(3.5, 1003.6), (5.7, 1005.8)])
        self.assertEqual(rate, 0.0)
        self.assertAlmostEqual(base, 1000.1)


class Records(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))

    def tearDown(self):
        for path in self.folder.rglob("*"):
            path.chmod(stat.S_IRWXU)
        shutil.rmtree(self.folder, ignore_errors=True)

    def test_an_unreadable_telemetry_file_is_a_cache_miss_not_a_crash(self):
        telemetry = self.folder / "main.gesture-telemetry.json"
        telemetry.write_text('{"events": []}')
        telemetry.chmod(0)
        if os.access(telemetry, os.R_OK):
            self.skipTest("this user reads files without read permission, so the file can't be made unreadable")
        self.assertTrue(hillclimb.file_sha1(telemetry).startswith("unreadable"))
        self.assertEqual(hillclimb.telemetry_events(telemetry), [])
        self.assertIsNone(hillclimb.file_sha1(self.folder / "missing.json"))

    def test_a_memory_sampler_error_reaches_the_series_and_the_summary(self):
        point = hillclimb.memory_point("after idle-baseline", lambda: {"unit": "MB", "error": "agent-device perf memory sample: timed out"})
        self.assertEqual(point["error"], "agent-device perf memory sample: timed out")
        text = hillclimb.markdown("ios", "label", {"scenarios": {}, "memory_series": [point]})
        self.assertIn("unmeasured: agent-device perf memory sample: timed out", text)

    def test_a_physical_iphone_window_skips_the_log_check_it_cant_make(self):
        part = {"part": "main", "physical_device": True}
        hillclimb.check_state("ios", "deck-open-close", part, "")
        self.assertNotIn("invalid", part)
        self.assertIn("skipped", part["state_check"])

    def test_a_deck_that_opened_five_times_but_closed_four_is_invalid(self):
        part = {"part": "main"}
        log = "\n".join(["PAGELAB deck shown with 9 tabs"] * 5 + ["PAGELAB perf card open 900ms | js"] * 4)
        hillclimb.check_state("android", "deck-open-close", part, log)
        self.assertIn("4 of the 5", part["invalid"])

    def test_a_window_without_a_build_line_says_its_build_wasnt_checked(self):
        part = {"part": "main"}
        hillclimb.check_build(part, "PAGELAB perf card open 900ms", "4f41a3092")
        self.assertTrue(part["build_check"].startswith("not checked"))
        self.assertNotIn("invalid", part)

    def test_a_partial_run_on_another_phone_is_refused_for_a_bundle_from_before_identities(self):
        out = self.folder / "android" / "label"
        out.mkdir(parents=True)
        (out / "raw.json").write_text(json.dumps({"scenarios": {"idle-baseline": [{"part": "main"}]}, "commit": "abc", "build": "apk", "device": {"serial": "c39d2814"}}))

        class Driver:
            def __init__(self):
                self.out = out

            def identity(self):
                return "Android phone 0000000"

            def prepare_device(self):
                raise AssertionError("the device was touched before the label was checked")

        args = type("Args", (), {"only": "cold-start", "commit": "abc", "label": "label"})()
        with self.assertRaisesRegex(SystemExit, "mix devices"):
            hillclimb.capture("ios", Driver(), args, "apk")

    def test_a_failed_final_memory_read_still_builds_the_bundle(self):
        out_root = hillclimb.OUT_ROOT
        hillclimb.OUT_ROOT = self.folder
        out = self.folder / "ios" / "label"
        out.mkdir(parents=True)

        class Driver:
            def __init__(self):
                self.out = out

            def identity(self):
                return "iOS simulator X"

            def prepare_device(self):
                return {}

            def install(self, target):
                return None

            def warm_up(self):
                return None

            def scenario(self, name):
                return [{"part": "main"}]

            def window_log(self, name, part):
                return ""

            def host_sample(self):
                return {"host": "shiv", "cores": 12, "load1": 2.0, "swap_used_mb": 100.0, "memory_free_percent": 60}

            def memory(self):
                raise RuntimeError("ps timed out")

        args = type("Args", (), {"only": "idle-baseline", "commit": "abc", "label": "label"})()
        try:
            hillclimb.capture("ios", Driver(), args, None)
        finally:
            hillclimb.OUT_ROOT = out_root
        raw = json.loads((out / "raw.json").read_text())
        self.assertIn("ps timed out", raw["memory"]["error"])
        self.assertTrue((out / "summary.md").exists())

    def test_a_simulator_window_without_its_app_line_is_invalid(self):
        part = {"part": "main"}
        hillclimb.check_state("ios", "deck-open-close", part, "PAGELAB perf card open 900ms | js")
        self.assertIn("1 of the 5", part["invalid"])

    def test_a_window_where_another_build_ran_is_invalid(self):
        part = {"part": "run1"}
        hillclimb.check_build(part, "1796025820.5 I ReactNativeJS: PAGELAB build 15d17ce41aada1f2ab5c75941bcfb232a92e87df dirty: no", "4f41a30922f2a72ae6e42014aa972e8ecb8057bf")
        self.assertIn("15d17ce41", part["invalid"])
        same = {"part": "run2"}
        hillclimb.check_build(same, "ARDIA build 4f41a30922f2a72ae6e42014aa972e8ecb8057bf dirty: no", "4f41a3092")
        self.assertNotIn("invalid", same)
        self.assertEqual(same["build_check"], "the app logged build 4f41a3092, the bundle's commit")

    def test_a_physical_bundle_is_described_by_its_own_timing(self):
        text = hillclimb.markdown("ios", "label", {"scenarios": {}, "device": {"physical_iphone": "0000-0000"}})
        self.assertIn("A physical iPhone", text)
        self.assertNotIn("Simulator timings are not device timings", text)
        self.assertNotIn("status bar flashes at known Mac times", text)

    def test_a_partial_run_on_another_device_is_refused(self):
        out = self.folder / "ios" / "label"
        out.mkdir(parents=True)
        (out / "raw.json").write_text(json.dumps({"scenarios": {"idle-baseline": [{"part": "main"}]}, "commit": "abc", "build": "app",
                                                   "device_identity": "iOS simulator AAAA in the default device set on mac"}))

        class Driver:
            def __init__(self):
                self.out = out

            def identity(self):
                return "physical iPhone BBBB on mac"

            def prepare_device(self):
                raise AssertionError("the device was touched before the label was checked")

        args = type("Args", (), {"only": "cold-start", "commit": "abc", "label": "label"})()
        with self.assertRaisesRegex(SystemExit, "mix devices"):
            hillclimb.capture("ios", Driver(), args, "app")


class PhysicalIPhone(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        self.saved = {key: os.environ.get(key) for key in ("AGENT_DEVICE", "PERF_SIM_UDID")}
        self.out_root = hillclimb.OUT_ROOT
        hillclimb.OUT_ROOT = self.folder

    def tearDown(self):
        hillclimb.OUT_ROOT = self.out_root
        for key, value in self.saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        shutil.rmtree(self.folder, ignore_errors=True)

    def test_an_iphone_devicectl_cant_find_is_refused_even_though_its_error_names_the_udid(self):
        os.environ["AGENT_DEVICE"] = "/bin/false"
        phone = hillclimb.IPhoneDevice("test-label", "00008140-000000000000001C")
        answers = {"error": {"code": 1000, "userInfo": {"DeviceName": {"string": "00008140-000000000000001C"},
                                                         "NSLocalizedDescription": {"string": "The specified device was not found."}}}, "info": {}}
        phone.devicectl = lambda args, timeout=120: answers
        phone.mac = lambda command, timeout=120: self.fail(f"the Mac was asked to {command} before the iPhone was found")
        with self.assertRaisesRegex(SystemExit, "was not found"):
            phone.prepare_device()


FOOTPRINT_OUTPUT = """com.apple.WebKit.WebContent [33818]: 64-bit    Footprint: 32 MB (16384 bytes per page)
Shared with com.apple.WebKit.Networking [33800]:
Shared with com.apple.WebKit.GPU [33798]:
    phys_footprint: 32 MB
    phys_footprint_peak: 36 MB
com.apple.WebKit.GPU [33798]: 64-bit    Footprint: 23 MB (16384 bytes per page)
Shared with com.apple.WebKit.WebContent [33818]:
    phys_footprint: 23 MB
    phys_footprint_peak: 44 MB
Ardia [33790]: 64-bit    Footprint: 1.2 GB (16384 bytes per page)
    phys_footprint: 1.2 GB
footprint: Unable to find pid for process matching '999999'
"""

MAC_HOST_OUTPUT = """{ 2.04 8.77 13.70 }
12
vm.swapusage: total = 4096.00M  used = 2875.88M  free = 1220.12M  (encrypted)
System-wide memory free percentage: 63%
shiv
Mac18,5
"""

LINUX_HOST_OUTPUT = """19.26 22.25 24.41 6/2587 542617
16
MemTotal:       31715196 kB
MemAvailable:   16747972 kB
SwapTotal:      24245752 kB
SwapFree:       21541784 kB
corex
"""


class Footprint(unittest.TestCase):
    def test_each_process_gets_its_phys_footprint_and_a_missing_one_none(self):
        found = hillclimb.parse_footprints(FOOTPRINT_OUTPUT)
        self.assertEqual(found, {33818: 32.0, 33798: 23.0, 33790: 1228.8})

    def setUp(self):
        self.saved = {key: os.environ.get(key) for key in ("AGENT_DEVICE", "PERF_SIM_UDID")}

    def tearDown(self):
        for key, value in self.saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value

    def test_simulator_memory_is_phys_footprint_with_rss_kept_second(self):
        os.environ["AGENT_DEVICE"] = "/bin/false"
        os.environ["PERF_SIM_UDID"] = "SIM"
        out_root = hillclimb.OUT_ROOT
        folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        hillclimb.OUT_ROOT = folder
        try:
            phone = hillclimb.IPhone("label")
        finally:
            hillclimb.OUT_ROOT = out_root
        listing = ("  100     1  2048 /sbin/launchd_sim\n"
                   "33790   100 70656 /Users/x/Library/Developer/CoreSimulator/Devices/SIM/data/Containers/Bundle/Application/A/Ardia.app/Ardia\n"
                   "33818   100 40960 /System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.WebContent.xpc/com.apple.WebKit.WebContent\n"
                   "33798   100 20480 /System/Library/Frameworks/WebKit.framework/XPCServices/com.apple.WebKit.GPU.xpc/com.apple.WebKit.GPU\n"
                   "33900   100 30000 /Users/x/Library/Developer/CoreSimulator/Devices/SIM/data/Containers/Bundle/Application/B/AgentDeviceRunnerUITests-Runner.app/AgentDeviceRunnerUITests-Runner\n"
                   "LAUNCHD 100\n")
        phone.mac = lambda command, timeout=120: subprocess.CompletedProcess(command, 0, FOOTPRINT_OUTPUT if command.startswith("footprint") else listing, "")
        memory = phone.memory()
        shutil.rmtree(folder, ignore_errors=True)
        self.assertEqual(memory["total_mb"], 1283.8)
        self.assertEqual(memory["app_mb"], 1228.8)
        self.assertEqual(memory["rss_total_mb"], 129.0)
        self.assertIn("phys_footprint", memory["measure"])
        self.assertEqual([member["footprint_mb"] for member in memory["processes"]], [1228.8, 23.0, 32.0])


class HostLoad(unittest.TestCase):
    def test_a_mac_and_corex_are_read_alike(self):
        mac = hillclimb.parse_host_mac(MAC_HOST_OUTPUT)
        self.assertEqual((mac["host"], mac["cores"], mac["load1"], mac["swap_used_mb"], mac["memory_free_percent"]), ("shiv", 12, 2.04, 2875.88, 63))
        linux = hillclimb.parse_host_linux(LINUX_HOST_OUTPUT)
        self.assertEqual((linux["host"], linux["cores"], linux["load1"], linux["memory_free_percent"]), ("corex", 16, 19.26, 53))
        self.assertAlmostEqual(linux["swap_used_mb"], (24245752 - 21541784) / 1024, places=1)

    def test_load_over_the_cores_or_growing_swap_marks_the_scenario(self):
        calm = {"host": "shiv", "cores": 12, "load1": 3.0, "swap_used_mb": 2000.0, "memory_free_percent": 60}
        self.assertFalse(hillclimb.host_verdict(calm, dict(calm, load1=4.0), 1.0)["under_load"])
        busy = hillclimb.host_verdict(calm, dict(calm, load1=13.5), 1.0)
        self.assertTrue(busy["under_load"])
        self.assertIn("13.5", busy["why"])
        swapping = hillclimb.host_verdict(calm, dict(calm, swap_used_mb=2500.0), 1.0)
        self.assertTrue(swapping["under_load"])
        self.assertIn("500 MB", swapping["why"])

    def test_require_calm_waits_a_bounded_time_then_refuses(self):
        now = [0.0]
        busy = {"host": "corex", "cores": 16, "load1": 20.0, "swap_used_mb": 100.0, "memory_free_percent": 50}
        with self.assertRaisesRegex(SystemExit, "corex isn't calm"):
            hillclimb.wait_for_calm(lambda: dict(busy), 1.0, 60, clock=lambda: now[0], sleep=lambda seconds: now.__setitem__(0, now[0] + seconds))
        self.assertLessEqual(now[0], 70)

    def test_require_calm_starts_once_two_samples_agree_the_host_is_calm(self):
        now = [0.0]
        samples = iter([{"host": "shiv", "cores": 12, "load1": 14.0, "swap_used_mb": 100.0, "memory_free_percent": 60}] +
                       [{"host": "shiv", "cores": 12, "load1": 3.0, "swap_used_mb": 100.0, "memory_free_percent": 60}] * 5)
        found = hillclimb.wait_for_calm(lambda: next(samples), 1.0, 120, clock=lambda: now[0], sleep=lambda seconds: now.__setitem__(0, now[0] + seconds))
        self.assertEqual(found["load1"], 3.0)

    def run_wait(self, samples, timeout_s):
        now = [0.0]
        taken = []

        def sample():
            taken.append(now[0])
            return dict(next(samples))
        try:
            return hillclimb.wait_for_calm(sample, 1.0, timeout_s, clock=lambda: now[0], sleep=lambda seconds: now.__setitem__(0, now[0] + seconds)), taken, now[0]
        except SystemExit as stop:
            return stop, taken, now[0]

    def test_a_busy_sample_resets_the_count_so_two_calm_samples_must_follow_it(self):
        calm = {"host": "shiv", "cores": 12, "load1": 3.0, "swap_used_mb": 100.0, "memory_free_percent": 60}
        found, taken, _ = self.run_wait(iter([dict(calm, load1=20.0), calm, calm, calm]), 120)
        self.assertEqual(found["load1"], 3.0)
        self.assertEqual(len(taken), 3)

    def test_a_host_that_gives_no_readings_is_never_calm(self):
        empty = {"host": None, "cores": None, "load1": None, "swap_used_mb": None, "memory_free_percent": None}
        stop, _, _ = self.run_wait(iter([empty] * 50), 60)
        self.assertIsInstance(stop, SystemExit)
        self.assertIn("no reading", str(stop))

    def test_a_wait_too_short_for_two_samples_refuses_rather_than_running_late(self):
        calm = {"host": "shiv", "cores": 12, "load1": 3.0, "swap_used_mb": 100.0, "memory_free_percent": 60}
        stop, taken, ended = self.run_wait(iter([calm] * 5), 5)
        self.assertIsInstance(stop, SystemExit)
        self.assertLessEqual(ended, 5)

    def test_summary_names_the_host_and_marks_timings_taken_under_load(self):
        raw = {"scenarios": {"tab-switch": [{"part": "main", "host": {"under_load": True, "why": "load 13.5 on 12 cores"}}]},
               "host": {"host": "shiv", "model": "Mac18,5", "cores": 12}, "device": {"simulator": "PerfHillclimb (UDID) (Booted)", "udid": "UDID", "host": "mini"}}
        text = hillclimb.markdown("ios", "label", raw)
        self.assertIn("**capture host:** shiv (Mac18,5, 12 cores)", text)
        self.assertIn("host under load: load 13.5 on 12 cores", text)

    def test_a_capture_with_require_calm_refuses_before_any_scenario_on_a_busy_host(self):
        folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        out = folder / "ios" / "label"
        out.mkdir(parents=True)
        ran = []

        class Driver:
            def __init__(self):
                self.out = out

            def identity(self):
                return "iOS simulator X"

            def prepare_device(self):
                return {}

            def install(self, target):
                return None

            def warm_up(self):
                return None

            def host_sample(self):
                return {"host": "shiv", "cores": 12, "load1": 30.0, "swap_used_mb": 100.0, "memory_free_percent": 60}

            def scenario(self, name):
                ran.append(name)
                return [{"part": "main"}]

            def window_log(self, name, part):
                return ""

            def memory(self):
                return {"unit": "MB", "total_mb": 1.0}

        args = type("Args", (), {"only": "idle-baseline", "commit": "abc", "label": "label", "require_calm": True, "calm_wait": 0, "calm_load": 1.0})()
        out_root = hillclimb.OUT_ROOT
        hillclimb.OUT_ROOT = folder
        try:
            with self.assertRaisesRegex(SystemExit, "isn't calm"):
                hillclimb.capture("ios", Driver(), args, None)
        finally:
            hillclimb.OUT_ROOT = out_root
            shutil.rmtree(folder, ignore_errors=True)
        self.assertEqual(ran, [])


def miui_down(at, device):
    return (f"         {at:.3f}  2133  2565 D MIUIInput: [MotionEvent] publisher action=0x0, deviceId={device}, 2311221033, "
            "channel 'e6d7c56 com.ardia.browser.android.dev/com.ardia.browser.android.MainActivity (server)'")


class ForeignTouches(unittest.TestCase):
    def schedule(self, count):
        return [{"scheduled_ms": index * 1700, "kind": "tap", "at": [573, 1234]} for index in range(count)]

    def test_a_window_another_process_also_touched_is_invalid(self):
        log = "\n".join([miui_down(1796077354.0 + index * 1.6, 4801) for index in range(7)] + [miui_down(1796077354.3 + index * 1.7, 4800) for index in range(4)])
        part = {"part": "main", "touch_paths": self.schedule(8)}
        hillclimb.check_touches(part, log)
        self.assertIn("2 input devices", part["invalid"])

    def test_a_window_whose_touches_dont_match_its_schedule_is_invalid(self):
        part = {"part": "open-close", "touch_paths": self.schedule(8)}
        hillclimb.check_touches(part, "")
        self.assertIn("0 touch downs for the 8", part["invalid"])

    def test_a_clean_window_passes_and_says_so(self):
        part = {"part": "main", "touch_paths": self.schedule(8)}
        hillclimb.check_touches(part, "\n".join(miui_down(1796077354.3 + index * 1.7, 4800) for index in range(8)))
        self.assertNotIn("invalid", part)
        self.assertEqual(part["touch_check"], "8 touch downs from one input device, matching the window's 8 scheduled touches")

    def test_an_agentos_window_with_one_device_passes(self):
        part = {"part": "typing"}
        hillclimb.check_touches(part, "\n".join(miui_down(1796077354.3 + index, 5000) for index in range(4)))
        self.assertNotIn("invalid", part)


class SharedPhone(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        self.saved = os.environ.get("PERF_ADB")
        self.out_root = hillclimb.OUT_ROOT
        hillclimb.OUT_ROOT = self.folder

    def tearDown(self):
        hillclimb.OUT_ROOT = self.out_root
        if self.saved is None:
            os.environ.pop("PERF_ADB", None)
        else:
            os.environ["PERF_ADB"] = self.saved
        shutil.rmtree(self.folder, ignore_errors=True)

    def wrapper(self, body):
        script = self.folder / "f4-adb"
        script.write_text(f"#!/bin/bash\n{body}\n")
        script.chmod(0o755)
        os.environ["PERF_ADB"] = str(script)

    def test_adb_goes_through_the_turn_wrapper(self):
        self.wrapper('echo "args:$*"')
        phone = hillclimb.Android("label", "c39d2814")
        self.assertEqual(phone.adb("shell", "echo", "hi").stdout.strip(), "args:shell echo hi")

    def test_a_wrapper_that_says_its_not_our_turn_stops_the_run(self):
        self.wrapper('echo "f4-adb: not your turn (deck holds the F4)" >&2; exit 3')
        phone = hillclimb.Android("label", "c39d2814")
        with self.assertRaisesRegex(SystemExit, "not your turn"):
            phone.adb("get-state")


STUB_PHONE = r"""#!/bin/bash
refuse() { echo "f4-adb: not your turn (deck holds the F4)" >&2; exit 3; }
case "$*" in
  get-state) echo device ;;
  *"pkill -INT screenrecord"*) [ -f "$STUB_LOG.rec" ] && kill "$(cat "$STUB_LOG.rec")" 2>/dev/null; rm -f "$STUB_LOG.rec" ;;
  *"screenrecord"*) [ "$STUB_REFUSE" = screenrecord ] && refuse; echo $$ > "$STUB_LOG.rec"; trap 'exit 0' INT TERM; while :; do sleep 0.2; done ;;
  *"framestats"*) [ "$STUB_REFUSE" = framestats ] && refuse; echo "---PROFILEDATA---"; echo "---PROFILEDATA---" ;;
  *"dumpsys window"*) echo "mRotation=ROTATION_0" ;;
  *"pidof"*) echo 4242 ;;
  *"/proc/"*"/stat"*) echo "4242 (ardia) S 1 2 3 4 5 6 7 8 9 10 11 12 100 50 0" ;;
  *"logcat -d"*) cat "$STUB_LOG" 2>/dev/null ;;
  pull*) : > "${@: -1}" ;;
  *) : ;;
esac
"""


class WindowRefusals(unittest.TestCase):
    def setUp(self):
        self.folder = Path(tempfile.mkdtemp(prefix="hillclimb-test-"))
        self.saved = {key: os.environ.get(key) for key in ("PERF_ADB", "STUB_REFUSE", "STUB_LOG")}
        self.out_root = hillclimb.OUT_ROOT
        hillclimb.OUT_ROOT = self.folder
        stub = self.folder / "f4-adb"
        stub.write_text(STUB_PHONE)
        stub.chmod(0o755)
        os.environ["PERF_ADB"] = str(stub)
        os.environ["STUB_LOG"] = str(self.folder / "logcat.txt")
        os.environ.pop("STUB_REFUSE", None)
        self.phone = hillclimb.Android("label", "c39d2814")
        self.ran = []

    def tearDown(self):
        hillclimb.OUT_ROOT = self.out_root
        for key, value in self.saved.items():
            if value is None:
                os.environ.pop(key, None)
            else:
                os.environ[key] = value
        shutil.rmtree(self.folder, ignore_errors=True)

    def action(self, folder):
        self.ran.append(True)
        hillclimb.hold(1.0)

    def test_a_refused_screenrecord_stops_the_window_before_its_action(self):
        os.environ["STUB_REFUSE"] = "screenrecord"
        with self.assertRaisesRegex(SystemExit, "not your turn"):
            self.phone.window("idle-baseline", "main", self.action, settle=0.1)
        self.assertEqual(self.ran, [])

    def test_a_refusal_in_the_frame_poller_stops_the_window(self):
        os.environ["STUB_REFUSE"] = "framestats"
        with self.assertRaisesRegex(SystemExit, "during the window"):
            self.phone.window("idle-baseline", "main", self.action, settle=0.1)

    def test_a_window_that_expects_no_touches_fails_on_a_foreign_one(self):
        (self.folder / "logcat.txt").write_text(miui_down(1796077354.0, 4801) + "\n")
        part = self.phone.window("idle-baseline", "main", self.action, settle=0.1)
        self.assertEqual(part["touch_paths"], [])
        hillclimb.check_touches(part, self.phone.window_log("idle-baseline", part))
        self.assertIn("1 touch downs for the 0", part["invalid"])

    def test_an_agentos_window_has_no_schedule_to_count_against(self):
        part = self.phone.window("pinch-zoom", "main", self.action, settle=0.1, scheduled=False)
        self.assertNotIn("touch_paths", part)


if __name__ == "__main__":
    unittest.main(verbosity=2)
