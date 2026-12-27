import json
import os
import pty
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest

sys.dont_write_bytecode = True

INSTALL_SH = os.path.join(os.path.dirname(__file__), "..", "..", "script", "install.sh")
NEW_MARKER = "new build\n"
OLD_MARKER = "old build\n"
RESTART_HINT = "Specula is running. Restart it to use the new version."
START_DEADLINE_SECONDS = 30
TERMINAL_DEADLINE_SECONDS = 60
BOLD = "\x1b[1m"
DIM = "\x1b[2m"
BLUE = "\x1b[1;34m"
GREEN = "\x1b[32m"
RESET = "\x1b[0m"


def write_file(path, content):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as file:
        file.write(content)


def read_file(path):
    with open(path, encoding="utf-8") as file:
        return file.read()


def make_dmg(root, name, files):
    source = os.path.join(root, name + "-src")
    for relative, content in files.items():
        write_file(os.path.join(source, relative), content)
    dmg = os.path.join(root, name + ".dmg")
    subprocess.run(
        ["hdiutil", "create", "-quiet", "-volname", "Specula", "-srcfolder", source, "-fs", "HFS+", "-format", "UDZO", dmg],
        check=True,
    )
    return dmg


def expected_output(install_dir, dmg_name, replaced=False, color=False):
    bold, dim, blue, green, reset = (BOLD, DIM, BLUE, GREEN, RESET) if color else ("",) * 5
    target = install_dir + "/Specula.app"

    def step(text):
        return f"{blue}==>{reset} {bold}{text}{reset}"

    def detail(text):
        return f"    {dim}{text}{reset}"

    lines = [
        step("Checking the latest version"),
        detail("Specula 1.2.3"),
        step("Downloading " + dmg_name),
        step("Installing to " + install_dir),
        *([detail("Replaced the existing Specula.app")] if replaced else []),
        "",
        f"{green}✔ Specula 1.2.3 is installed in {bold}{target}{reset}",
        "",
        "Next steps:",
        f'  Open Specula:       open "{target}"',
        '  Command line tool:  in Specula, choose Install Shell Command "specula"',
        "                      from the Specula menu, then run: specula .",
    ]
    return "".join(line + "\n" for line in lines)


@unittest.skipUnless(sys.platform == "darwin", "install.sh needs macOS tools (hdiutil, plutil, ditto)")
class InstallShTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.shared = tempfile.mkdtemp(prefix="install-sh-shared-")
        cls.good_dmg = make_dmg(cls.shared, "good", {"Specula.app/marker": NEW_MARKER})
        cls.empty_dmg = make_dmg(cls.shared, "empty", {"README": "no app here\n"})

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.shared, ignore_errors=True)

    def setUp(self):
        self.root = tempfile.mkdtemp(prefix="install-sh-test-")
        self.addCleanup(shutil.rmtree, self.root, ignore_errors=True)
        self.install_dir = os.path.join(self.root, "apps")
        self.tmp_dir = os.path.join(self.root, "tmp")
        os.makedirs(self.install_dir)
        os.makedirs(self.tmp_dir)

    def manifest(self, dmg_url):
        path = os.path.join(self.root, "latest.json")
        write_file(path, json.dumps({"version": "1.2.3", "platforms": {"darwin-aarch64": {"url": dmg_url}}}))
        return "file://" + path

    def install_env(self, manifest_url):
        env = dict(os.environ)
        env["SPECULA_INSTALL_DIR"] = self.install_dir
        env["SPECULA_MANIFEST_URL"] = manifest_url
        env["TMPDIR"] = self.tmp_dir
        return env

    def run_install(self, manifest_url, path_prefix=None):
        env = self.install_env(manifest_url)
        if path_prefix:
            env["PATH"] = path_prefix + os.pathsep + env["PATH"]
        return subprocess.run(["sh", INSTALL_SH], env=env, capture_output=True, text=True)

    def run_on_terminal(self, stdout_tty=True, stderr_tty=True, extra_env=None):
        env = self.install_env(self.manifest("file://" + self.good_dmg))
        env.pop("NO_COLOR", None)
        env["TERM"] = "xterm-256color"
        env.update(extra_env or {})
        output = self.run_and_capture(env, (stdout_tty, stderr_tty))
        stdout, stderr = (data.decode("utf-8") for data in output[:2])
        # A terminal turns each line feed into a carriage return and a line feed.
        if stdout_tty:
            stdout = stdout.replace("\r\n", "\n")
        self.assertEqual(output[2], 0, stderr)
        return stdout, stderr

    def run_and_capture(self, env, ttys):
        readers, open_fds, process, finished = [], set(), None, False
        try:
            writers = []
            for is_tty in ttys:
                reader, writer = pty.openpty() if is_tty else os.pipe()
                open_fds.update((reader, writer))
                readers.append(reader)
                writers.append(writer)
            # A new session lets the cleanup signal the installer together with the commands it started.
            process = subprocess.Popen(
                ["sh", INSTALL_SH],
                env=env,
                stdin=subprocess.DEVNULL,
                stdout=writers[0],
                stderr=writers[1],
                start_new_session=True,
            )
            for writer in writers:
                os.close(writer)
                open_fds.remove(writer)
            output = {reader: b"" for reader in readers}
            open_readers = list(readers)
            deadline = time.monotonic() + TERMINAL_DEADLINE_SECONDS
            while open_readers:
                ready = select.select(open_readers, [], [], max(0, deadline - time.monotonic()))[0]
                if not ready:
                    self.fail("the installer did not finish in time: " + repr(list(output.values())))
                for reader in ready:
                    chunk = os.read(reader, 4096)
                    if chunk:
                        output[reader] += chunk
                    else:
                        open_readers.remove(reader)
            returncode = process.wait(timeout=max(0, deadline - time.monotonic()))
            finished = True
            return (*output.values(), returncode)
        finally:
            if process and not finished:
                self.stop_process_group(process)
            for fd in open_fds:
                os.close(fd)

    def stop_process_group(self, process):
        # TERM comes first so that the installer's own cleanup can detach the disk image.
        for sent in (signal.SIGTERM, signal.SIGKILL):
            try:
                os.killpg(process.pid, sent)
                process.wait(timeout=5)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                pass
        process.wait()

    def installed_marker(self):
        return read_file(os.path.join(self.install_dir, "Specula.app", "marker"))

    def assert_failed_cleanly(self, result):
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("install.sh: ", result.stderr)
        self.assertEqual(os.listdir(self.tmp_dir), [], "temporary files were left behind")

    def put_old_app(self):
        write_file(os.path.join(self.install_dir, "Specula.app", "marker"), OLD_MARKER)

    # Summary: A fresh install copies Specula.app into the install directory and prints the version.
    def test_fresh_install_puts_the_app_in_place(self):
        # Act: Run the installer against a manifest that points at the good dmg.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It exits 0, names the version, installs the new build and leaves no temporary files.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1.2.3", result.stdout)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])
        self.assertEqual(os.listdir(self.tmp_dir), [])

    # Summary: A fresh install with piped output prints the steps, the result and the next steps as plain text.
    def test_piped_fresh_install_prints_plain_steps(self):
        # Arrange: Use an install directory with a space in its name.
        self.install_dir = os.path.join(self.root, "my apps")

        # Act: Run the installer with both outputs piped.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: Standard output is exactly the plain lines, without the replaced line.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, expected_output(self.install_dir, "good.dmg"))

        # Assert: Standard error is empty, so no progress bar is drawn.
        self.assertEqual(result.stderr, "")

    # Summary: Replacing an existing install adds the replaced line to the output.
    def test_replacing_an_install_says_so(self):
        # Arrange: Put an old build in the install directory.
        self.put_old_app()

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: Standard output holds the replaced line after the install step.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, expected_output(self.install_dir, "good.dmg", replaced=True))

    # Summary: On a terminal the output is colored and only the dmg download draws a progress bar.
    def test_terminal_output_has_colors_and_a_progress_bar(self):
        # Act: Run the installer with both outputs on a terminal.
        stdout, stderr = self.run_on_terminal()

        # Assert: Standard output is the colored lines.
        self.assertEqual(stdout, expected_output(self.install_dir, "good.dmg", color=True))

        # Assert: Standard error holds one finished progress bar.
        self.assertIn("#", stderr)
        self.assertIn("100.0%", stderr)
        self.assertEqual(stderr.count("\n"), 1, repr(stderr))

    # Summary: NO_COLOR and a dumb terminal each turn the colors off.
    def test_no_color_and_dumb_terminal_print_plain_text(self):
        for name, extra_env in (("NO_COLOR", {"NO_COLOR": "1"}), ("TERM=dumb", {"TERM": "dumb"})):
            with self.subTest(name):
                # Arrange: Start from an empty install directory.
                shutil.rmtree(self.install_dir)
                os.makedirs(self.install_dir)

                # Act: Run the installer on a terminal with the variable set.
                stdout, _ = self.run_on_terminal(extra_env=extra_env)

                # Assert: Standard output is the plain lines.
                self.assertEqual(stdout, expected_output(self.install_dir, "good.dmg"))

    # Summary: A NO_COLOR that is set but empty leaves the colors on.
    def test_empty_no_color_keeps_the_colors(self):
        # Act: Run the installer on a terminal with NO_COLOR set to an empty string.
        stdout, _ = self.run_on_terminal(extra_env={"NO_COLOR": ""})

        # Assert: Standard output is the colored lines.
        self.assertEqual(stdout, expected_output(self.install_dir, "good.dmg", color=True))

    # Summary: Colors follow standard output being a terminal, not standard error.
    def test_piped_stdout_is_plain_while_stderr_draws_progress(self):
        # Act: Run the installer with only standard error on a terminal.
        stdout, stderr = self.run_on_terminal(stdout_tty=False)

        # Assert: Standard output is plain and standard error holds the progress bar.
        self.assertEqual(stdout, expected_output(self.install_dir, "good.dmg"))
        self.assertIn("#", stderr)

    # Summary: The progress bar follows standard error being a terminal, not standard output.
    def test_piped_stderr_has_no_progress_while_stdout_is_colored(self):
        # Act: Run the installer with only standard output on a terminal.
        stdout, stderr = self.run_on_terminal(stderr_tty=False)

        # Assert: Standard output is colored and standard error is empty.
        self.assertEqual(stdout, expected_output(self.install_dir, "good.dmg", color=True))
        self.assertEqual(stderr, "")

    # Summary: An existing install is replaced, and the staging and backup directories are removed.
    def test_existing_install_is_replaced_without_leftovers(self):
        # Arrange: Put an old build in the install directory.
        self.put_old_app()

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: The app holds the new build and no hidden entries remain.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])

    # Summary: A dmg that cannot be downloaded stops with exit code 1 and keeps the existing install.
    def test_missing_dmg_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and point the manifest at a dmg that does not exist.
        self.put_old_app()
        missing = os.path.join(self.root, "missing.dmg")

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + missing))

        # Assert: It fails cleanly with curl's reason and the old build is untouched.
        self.assert_failed_cleanly(result)
        self.assertIn("curl: (", result.stderr)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])

    # Summary: A manifest without the darwin-aarch64 URL stops with exit code 1 and keeps the existing install.
    def test_manifest_without_url_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and write a manifest with no platforms.
        self.put_old_app()
        path = os.path.join(self.root, "latest.json")
        write_file(path, json.dumps({"version": "1.2.3", "platforms": {}}))

        # Act: Run the installer.
        result = self.run_install("file://" + path)

        # Assert: It fails cleanly and the old build is untouched.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)

    # Summary: A dmg without Specula.app stops with exit code 1, keeps the existing install and detaches the volume.
    def test_dmg_without_the_app_keeps_the_existing_install(self):
        # Arrange: Put an old build in place and point the manifest at the empty dmg.
        self.put_old_app()

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.empty_dmg))

        # Assert: It fails cleanly, the old build is untouched and nothing stays attached under the test directory.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])
        attached = subprocess.run(["hdiutil", "info"], capture_output=True, text=True).stdout
        self.assertNotIn(self.tmp_dir, attached)
        self.assertIn("does not contain Specula.app", result.stderr)

    def put_executable(self, app_parent):
        exe = os.path.join(app_parent, "Specula.app", "Contents", "MacOS", "specula")
        os.makedirs(os.path.dirname(exe), exist_ok=True)
        shutil.copy(sys.executable, exe)
        # An unsigned copy inside an .app makes macOS reject it as damaged, so the copy is ad-hoc signed.
        signed = subprocess.run(["codesign", "--force", "-s", "-", exe], capture_output=True, text=True)
        self.assertEqual(signed.returncode, 0, "codesign failed: " + signed.stderr)
        write_file(os.path.join(app_parent, "Specula.app", "marker"), OLD_MARKER)
        return exe

    def start_process(self, exe):
        # Copied arm64e system binaries such as /bin/sleep are killed, so the process is a copy of the interpreter.
        env = dict(os.environ, PYTHONHOME=sys.base_prefix)
        process = subprocess.Popen([exe, "-c", "import time; time.sleep(300)"], env=env)

        def stop():
            process.kill()
            process.wait()

        self.addCleanup(stop)
        expected = "n" + os.path.realpath(exe)
        deadline = time.monotonic() + START_DEADLINE_SECONDS
        while expected not in self.mapped_files(process.pid):
            if process.poll() is not None or time.monotonic() > deadline:
                self.fail("the test process did not start from " + exe)
            time.sleep(0.01)

    def mapped_files(self, pid):
        result = subprocess.run(["lsof", "-a", "-p", str(pid), "-d", "txt", "-Fn"], capture_output=True, text=True)
        return result.stdout.splitlines()

    # Summary: The restart hint is printed when the replaced app's executable is running.
    def test_hint_is_printed_when_the_replaced_app_is_running(self):
        # Arrange: Run a process from the old app in the install directory.
        self.start_process(self.put_executable(self.install_dir))

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It installs the new build and prints the hint between the success line and the next steps.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertIn(RESTART_HINT, result.stdout)
        hint = result.stdout.index(RESTART_HINT)
        self.assertLess(result.stdout.index("is installed in"), hint)
        self.assertLess(hint, result.stdout.index("Next steps:"))

    # Summary: The restart hint is not printed when only a specula process from another directory is running.
    def test_hint_is_not_printed_for_a_process_from_another_directory(self):
        # Arrange: Run a process from an app outside the install directory and leave the installed app stopped.
        self.put_executable(self.install_dir)
        other = os.path.join(self.root, "other")
        self.start_process(self.put_executable(other))

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It installs the new build without the hint.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertNotIn(RESTART_HINT, result.stdout)

    # Summary: The restart hint is printed when the install directory is passed as a symlink.
    def test_hint_is_printed_when_the_install_directory_is_a_symlink(self):
        # Arrange: Run a process from the old app in the real directory and pass a symlink to it.
        real = os.path.join(self.root, "real")
        self.start_process(self.put_executable(real))
        link = os.path.join(self.root, "link")
        os.symlink(real, link)
        self.install_dir = link

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It installs the new build and prints the hint.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertIn(RESTART_HINT, result.stdout)

    # Summary: A fresh install does not print the restart hint even when a specula process from another directory is running.
    def test_hint_is_not_printed_on_a_fresh_install(self):
        # Arrange: Run a process from an app outside the empty install directory.
        self.start_process(self.put_executable(os.path.join(self.root, "other")))

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It installs the new build without the hint.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertNotIn(RESTART_HINT, result.stdout)

    # Summary: A failing lsof does not stop the install and prints no restart hint.
    def test_failing_lsof_does_not_stop_the_install(self):
        # Arrange: Run a process from the old app and put a fake lsof that exits 1 first on PATH.
        self.start_process(self.put_executable(self.install_dir))
        fake_bin = os.path.join(self.root, "bin")
        fake_lsof = os.path.join(fake_bin, "lsof")
        write_file(fake_lsof, "#!/bin/sh\nexit 1\n")
        os.chmod(fake_lsof, 0o755)

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg), path_prefix=fake_bin)

        # Assert: It exits 0, installs the new build and prints no hint.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)
        self.assertNotIn(RESTART_HINT, result.stdout)

    def fake_mv(self, on_installing):
        fake_bin = os.path.join(self.root, "bin")
        fake_mv = os.path.join(fake_bin, "mv")
        write_file(
            fake_mv,
            "#!/bin/sh\n"
            'case "$1" in\n'
            "  *.Specula.app.installing)\n"
            f"    {on_installing} ;;\n"
            "esac\n"
            'exec /bin/mv "$@"\n',
        )
        os.chmod(fake_mv, 0o755)
        return fake_bin

    # Summary: A failed final swap rolls the old build back into place.
    def test_failed_swap_restores_the_existing_install(self):
        # Arrange: Put an old build in place and make moving the staged copy fail.
        self.put_old_app()
        fake_bin = self.fake_mv("exit 1")

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg), path_prefix=fake_bin)

        # Assert: It fails cleanly, the old build is back and no hidden entries remain.
        self.assert_failed_cleanly(result)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])

    # Summary: A signal between moving the old build aside and moving the new one in restores the old build.
    def test_signal_during_the_swap_restores_the_existing_install(self):
        # Arrange: Put an old build in place and make the staged move send TERM to the installer without moving.
        self.put_old_app()
        fake_bin = self.fake_mv("kill -TERM $PPID; exit 0")

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg), path_prefix=fake_bin)

        # Assert: It exits 1, the old build is back and no hidden entries or temporary files remain.
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.installed_marker(), OLD_MARKER)
        self.assertEqual(os.listdir(self.install_dir), ["Specula.app"])
        self.assertEqual(os.listdir(self.tmp_dir), [])

    # Summary: An explicitly set install directory is created when missing.
    def test_explicit_install_dir_is_created(self):
        # Arrange: Point the install directory at a nested path that does not exist.
        self.install_dir = os.path.join(self.root, "nested", "apps")

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg))

        # Assert: It installs into the new directory.
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installed_marker(), NEW_MARKER)

    # Summary: A missing default install directory is an error and is not created.
    def test_missing_default_install_dir_fails(self):
        # Arrange: Run without SPECULA_INSTALL_DIR on a machine where /Applications is replaced by a missing path.
        env = dict(os.environ, TMPDIR=self.tmp_dir)
        env.pop("SPECULA_INSTALL_DIR", None)
        script = os.path.join(self.root, "install-default.sh")
        write_file(script, read_file(INSTALL_SH).replace(":-/Applications}", ":-" + self.root + "/missing}"))

        # Act: Run the modified installer.
        result = subprocess.run(["sh", script], env=env, capture_output=True, text=True)

        # Assert: It fails with exit 1 and does not create the directory.
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn("does not exist", result.stderr)
        self.assertFalse(os.path.exists(os.path.join(self.root, "missing")))

    # Summary: A machine that is not arm64 stops with exit code 1 before anything is installed.
    def test_non_arm64_machine_is_rejected(self):
        # Arrange: Put a fake uname first on PATH that reports x86_64.
        fake_bin = os.path.join(self.root, "bin")
        fake_uname = os.path.join(fake_bin, "uname")
        write_file(fake_uname, '#!/bin/sh\ncase "$1" in -m) echo x86_64 ;; *) echo Darwin ;; esac\n')
        os.chmod(fake_uname, 0o755)

        # Act: Run the installer.
        result = self.run_install(self.manifest("file://" + self.good_dmg), path_prefix=fake_bin)

        # Assert: It fails cleanly and installs nothing.
        self.assert_failed_cleanly(result)
        self.assertIn("arm64", result.stderr)
        self.assertEqual(os.listdir(self.install_dir), [])


if __name__ == "__main__":
    unittest.main()
