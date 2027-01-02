"""Every start of a program in the Rust code goes through `ragon_safegit::programs`, or is listed here.

The working folder is often a project, whose files other people and the agent write, so a program must
not be found there. This test reads the sources: a new start of a program, or a new search of `PATH`,
fails until it uses the module or is listed with the reason why its file is settled already.
"""

import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODULE = "ragon-rs/safegit/src/programs.rs"
FROM_MODULE = re.compile(r"(?:(?:ragon_safegit|crate)::)?programs::(?:system|powershell|shell)\(")
RAW = re.compile(
    r"\bCreateProcess(?:AsUser|WithLogon|WithToken)?[AW]?\s*\(|\bShellExecute(?:Ex)?[AW]?\s*\(|\bposix_spawnp?\s*\("
    r"|\b(?:libc::)exec[lv]\w*\s*\(|\bopen::that\w*\s*\(|\bwebbrowser::open\w*\s*\(|\bCommandBuilder::(?:new|from_argv)\s*\("
)

OWN = "beside Ragon's own program, from the path that this process was started by"
CALLER = "this process's own program, by its full path"
FIXED = "a full path in the source"
FOUND = "the full path that ragon_safegit::programs, or this file's own check of full paths, gave"
INSTALLED = "inside a folder that Ragon installed, joined to its full path"
RECORDED = "the words of a service that an administrator registered, with full paths"
CHILD = "the search path for a child: this process only passes it on"
SYSTEM_ROOT = "Windows' own program below a SystemRoot that is refused where it is missing"
STAND_IN = "a stand-in, in test builds only"
GO_CACHE = "reads GOPATH, a folder of modules; starts nothing"
CHROMIUM = "the browser that `launch_capped` refuses unless its path is absolute"
BUILD = "the build script's own look for a test tool; it is not in the product"
SSH = "ssh's full path from `tunnel::ssh_program`"
NETBIRD = "NetBird's client: a fixed path, its service's registered program, or the lookup's answer"
PRESENCE = (
    "asks only whether a VPN client's file is there, and refuses more when it is; starts nothing"
)
TOOLS = "the folder of stand-ins that a test names; without one the lookup is used"
DOWNLOAD = "the installer that this process downloaded and checked, by its full path"
WATCHDOG = (
    "its environment is cleared and its folder is / or the system's; a "
    "name is looked for in the system's folders only"
)
RUNTIME = "`resolve_admin_executable`: absolute candidates only"
ADMIN_FOLDER = (
    "a folder that administrators alone write, on the drive that `GetSystemDirectoryW` names"
)
SYSTEM_FOLDER = "Windows' own PowerShell below the folder that `GetSystemDirectoryW` names, with its own modules"

# (file, what is started): how often, and why the module is not needed there.
KNOWN: dict[tuple[str, str], tuple[int, str]] = {
    ("forge/windows/ragon-forge/src/forgejo.rs", "&self.program"): (1, INSTALLED),
    ("ragon-code-rs/src/index/host.rs", "&self.stand_in[0]"): (1, STAND_IN),
    ("ragon-code-rs/src/index/mod.rs", "exe"): (1, CALLER),
    ("ragon-code-rs/src/index/plan.rs", "split_paths"): (1, GO_CACHE),
    ("ragon-docs-rs/src/session.rs", "exe"): (3, CALLER),
    ("ragon-rs/advise/src/lan.rs", "program"): (1, FIXED),
    ("ragon-rs/automations-sched/src/host.rs", "split_paths"): (1, CHILD),
    ("ragon-rs/browser/src/clean.rs", "executable"): (1, CHROMIUM),
    ("ragon-rs/browser/src/guard.rs", "&self.systemd_run"): (2, FIXED),
    ("ragon-rs/browser/src/guard.rs", "executable"): (2, CHROMIUM),
    ("ragon-rs/desk/src/lib.rs", "python"): (1, INSTALLED),
    ("ragon-rs/desk/src/python.rs", "&program"): (1, INSTALLED),
    (
        "ragon-rs/model-transfer/src/windows.rs",
        r'Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe")',
    ): (1, SYSTEM_ROOT),
    ("ragon-rs/model-transfer/src/windows.rs", "std::env::current_exe()?"): (1, CALLER),
    ("ragon-rs/names/src/renewal.rs", "&self.lego"): (2, RECORDED),
    ("ragon-rs/names/src/renewal.rs", "program"): (1, FOUND),
    ("ragon-rs/names/src/tls.rs", "program"): (1, FOUND),
    ("ragon-rs/node-locator/src/lib.rs", 'find_program("netbird")?'): (1, FOUND),
    ("ragon-rs/node-locator/src/lib.rs", "program"): (1, FOUND),
    ("ragon-rs/node-locator/src/lib.rs", "split_paths"): (1, FOUND),
    ("ragon-rs/node-monitor/src/child_probe.rs", "executable"): (2, CALLER),
    ("ragon-rs/node-monitor/src/host.rs", "&executable"): (1, CALLER),
    ("ragon-rs/node-package/src/health.rs", "&self.ragon"): (1, RECORDED),
    ("ragon-rs/remote-node/build.rs", "candidate"): (1, BUILD),
    ("ragon-rs/remote-node/src/box_deploy.rs", "program"): (1, SSH),
    ("ragon-rs/remote-node/src/public_cert.rs", "program"): (1, INSTALLED),
    ("ragon-rs/remote-node/src/watch.rs", "client"): (1, FIXED),
    ("ragon-rs/signal/src/native_link.rs", "&java"): (1, INSTALLED),
    ("ragon-rs/signal/src/native_link.rs", "launcher"): (1, OWN),
    ("ragon-rs/signal/src/native_link.rs", "shell"): (1, SYSTEM_ROOT),
    ("ragon-rs/signal/src/rpc.rs", "&launch.program"): (1, INSTALLED),
    ("ragon-rs/src/audit.rs", "&exe"): (1, CALLER),
    ("ragon-rs/src/auth/pin.rs", '"/bin/launchctl"'): (1, FIXED),
    ("ragon-rs/src/compat_hooks.rs", '"/bin/sh"'): (1, FIXED),
    ("ragon-rs/src/compat_print.rs", "std::env::current_exe()?"): (1, CALLER),
    ("ragon-rs/src/daemon_env.rs", "split_paths"): (1, CHILD),
    ("ragon-rs/src/daemon_update.rs", '"/bin/sh"'): (1, FIXED),
    ("ragon-rs/src/daemon_update.rs", "ragon"): (2, INSTALLED),
    ("ragon-rs/src/daemon_update.rs", "split_paths"): (1, CHILD),
    ("ragon-rs/src/destination.rs", '"/sbin/route"'): (1, FIXED),
    ("ragon-rs/src/destination.rs", "&program"): (1, NETBIRD),
    ("ragon-rs/src/destination.rs", "split_paths"): (1, PRESENCE),
    (
        "ragon-rs/src/destination.rs",
        'if Path::new("/usr/sbin/ip").is_file() { "/usr/sbin/ip" } else { "/sbin/ip" }',
    ): (1, FIXED),
    ("ragon-rs/src/host_safety_macos.rs", '"/usr/sbin/ioreg"'): (1, FIXED),
    ("ragon-rs/src/mac_node_update.rs", '"/usr/sbin/chown"'): (1, FIXED),
    ("ragon-rs/src/mac_node_update.rs", "&python"): (1, INSTALLED),
    ("ragon-rs/src/mac_node_update.rs", "self.node.ragon()"): (1, INSTALLED),
    ("ragon-rs/src/night_run.rs", "&options.ragon"): (2, CALLER),
    ("ragon-rs/src/night_timer.rs", "ps"): (1, SYSTEM_ROOT),
    ("ragon-rs/src/node_pairing.rs", "ragon"): (1, CALLER),
    ("ragon-rs/src/node_update.rs", "&exe"): (1, CALLER),
    ("ragon-rs/src/node_update.rs", "&kept"): (1, INSTALLED),
    ("ragon-rs/src/node_update.rs", "exe"): (1, CALLER),
    ("ragon-rs/src/node_update.rs", "self.install.ragon()"): (1, INSTALLED),
    ("ragon-rs/src/refine.rs", "std::env::current_exe()?"): (1, CALLER),
    ("ragon-rs/src/remote_join.rs", "netbird"): (4, NETBIRD),
    ("ragon-rs/src/remote_join.rs", "systemctl"): (1, FIXED),
    ("ragon-rs/src/remote_primary.rs", "ssh"): (1, SSH),
    ("ragon-rs/src/remote_setup.rs", "&command.program"): (1, INSTALLED),
    ("ragon-rs/src/sandbox_share.rs", "&exe"): (1, CALLER),
    ("ragon-rs/src/seatbelt_rule.rs", "SANDBOX_EXEC"): (1, FIXED),
    ("ragon-rs/src/signal.rs", "bridge"): (1, OWN),
    ("ragon-rs/src/supervisor_macos.rs", '"/usr/bin/id"'): (1, FIXED),
    ("ragon-rs/src/uninstall.rs", "admin"): (2, INSTALLED),
    ("ragon-rs/src/uninstall.rs", 'home.join("powershell.exe")'): (1, SYSTEM_FOLDER),
    ("ragon-rs/src/uninstall_mac.rs", "tools.join(words[0])"): (1, TOOLS),
    ("ragon-rs/src/update.rs", "&launcher"): (1, INSTALLED),
    ("ragon-rs/src/update.rs", "delegate"): (1, INSTALLED),
    ("ragon-rs/src/update.rs", "program"): (1, FOUND),
    ("ragon-rs/src/update.rs", "setup"): (1, DOWNLOAD),
    ("ragon-rs/src/update_rollback.rs", "&program"): (1, INSTALLED),
    ("ragon-rs/src/update_rollback.rs", "&ragon"): (1, INSTALLED),
    ("ragon-rs/src/update_rollback.rs", "program"): (1, INSTALLED),
    ("ragon-rs/supervisor/src/advisor_stage.rs", "&stage.engine"): (1, RECORDED),
    ("ragon-rs/supervisor/src/bin/ragon-job-standin.rs", "me"): (1, STAND_IN),
    ("ragon-rs/supervisor/src/cli.rs", "exe"): (1, CALLER),
    ("ragon-rs/supervisor/src/job_service.rs", "start_guard::rescue()"): (
        1,
        "a full path under ProgramFiles, or empty, which starts nothing",
    ),
    ("ragon-rs/supervisor/src/jobs.rs", "xcode_select"): (1, FIXED),
    ("ragon-rs/supervisor/src/mac_pictures.rs", '"/usr/sbin/sysctl"'): (1, FIXED),
    ("ragon-rs/supervisor/src/mac_pictures.rs", "binary"): (1, RECORDED),
    ("ragon-rs/supervisor/src/memory_setup_windows.rs", "program"): (1, ADMIN_FOLDER),
    ("ragon-rs/supervisor/src/process.rs", "&self.program"): (1, RECORDED),
    ("ragon-rs/supervisor/src/state_folder.rs", "program"): (1, FIXED),
    ("ragon-rs/supervisor/src/telemetry_export.rs", "program"): (1, OWN),
    ("ragon-rs/sync/src/agent.rs", "&self.ragon"): (1, CALLER),
    ("ragon-rs/telemetry-store/src/child.rs", "program"): (1, OWN),
    ("ragon-rs/update-rollback/src/boot.rs", "program"): (1, FIXED),
    ("ragon-rs/update-rollback/src/entries.rs", "&args[0]"): (1, RECORDED),
    ("ragon-rs/update-rollback/src/firewall.rs", "program"): (1, SYSTEM_ROOT),
    ("ragon-rs/update-rollback/src/launchd.rs", 'folder.join("ragon")'): (1, INSTALLED),
    ("ragon-rs/update-rollback/src/manager.rs", "folder.join(program)"): (1, INSTALLED),
    ("ragon-rs/update-rollback/src/release.rs", '"/usr/bin/codesign"'): (1, FIXED),
    ("ragon-rs/update-rollback/src/services.rs", "program"): (1, RECORDED),
    ("ragon-rs/update-rollback/src/stopping.rs", "&args[0]"): (1, RECORDED),
    ("ragon-rs/update-rollback/src/typed.rs", "program"): (1, INSTALLED),
    ("ragon-rs/update-rollback/src/version_file.rs", '"/bin/sh"'): (1, FIXED),
    ("ragon-rs/watchdog/src/child.rs", "program"): (1, WATCHDOG),
    ("ragon-rs/watchdog/src/windows/child.rs", "folder.join(program)"): (1, WATCHDOG),
    ("ragon-rs/web/src/admin/native_runner.rs", "&exe"): (1, CALLER),
    ("ragon-rs/web/src/admin/native_runner.rs", "std::env::current_exe()?"): (1, CALLER),
    ("ragon-rs/web/src/admin/runtime.rs", "split_paths"): (1, RUNTIME),
    ("ragon-rs/web/src/app_server.rs", "&self.launch.ragon"): (1, CALLER),
    ("ragon-rs/web/src/cli.rs", '"/usr/sbin/scutil"'): (1, FIXED),
    ("ragon-rs/web/src/cli.rs", "&environment.ragon"): (1, CALLER),
    ("ragon-rs/web/src/cli.rs", 'home.join(".local/bin/ragon-admin")'): (1, INSTALLED),
    ("ragon-rs/web/src/documents.rs", "&launch.ragon"): (2, CALLER),
    ("ragon-rs/web/src/night_phone.rs", "&launch.ragon"): (1, CALLER),
    ("ragon-rs/web/src/prompts.rs", "&launch.ragon"): (1, CALLER),
    ("ragon-web-rs/src/node_locator.rs", 'find_program("netbird")?'): (1, FOUND),
    ("ragon-web-rs/src/node_locator.rs", "program"): (1, FOUND),
    ("ragon-web-rs/src/node_locator.rs", "split_paths"): (1, FOUND),
}


def _blank(text: list[str], start: int, end: int) -> None:
    for at in range(start, min(end, len(text))):
        if text[at] != "\n":
            text[at] = " "


def _masked(source: str) -> tuple[str, str]:
    """The source without its comments, and the same without its strings too; every place keeps its offset."""
    plain, bare = list(source), list(source)
    raw_string = re.compile(r'(?:b|c)?r(#*)"')
    letter = re.compile(r"'(\\.[^']*|[^\\'])'")
    at = 0
    while at < len(source):
        if source.startswith("//", at):
            end = source.find("\n", at)
            end = len(source) if end < 0 else end
            _blank(plain, at, end)
            _blank(bare, at, end)
        elif source.startswith("/*", at):
            depth, end = 1, at + 2
            while end < len(source) and depth:
                step = {"/*": 1, "*/": -1}.get(source[end : end + 2], 0)
                depth += step
                end += 2 if step else 1
            _blank(plain, at, end)
            _blank(bare, at, end)
        elif (found := raw_string.match(source, at)) and not (
            at and (source[at - 1].isalnum() or source[at - 1] == "_")
        ):
            end = source.find('"' + found[1], found.end())
            end = len(source) if end < 0 else end + 1 + len(found[1])
            _blank(bare, at, end)
        elif source[at] == '"':
            end = at + 1
            while end < len(source) and source[end] != '"':
                end += 2 if source[end] == "\\" else 1
            end += 1
            _blank(bare, at, end)
        elif found := letter.match(source, at):
            end = found.end()
            _blank(bare, at, end)
        else:
            end = at + 1
        at = end
    return "".join(plain), "".join(bare)


def _closing(text: str, at: int) -> int:
    """The place after the bracket that closes the one before `at`."""
    depth = 1
    while at < len(text) and depth:
        depth += (text[at] in "([{") - (text[at] in ")]}")
        at += 1
    return at


def _test_code(bare: str) -> list[tuple[int, int]]:
    """The items marked `#[test]` or `#[cfg(test)]`."""
    spans = []
    for mark in re.finditer(
        r"#\[(?:cfg\((?:all\()?[^\]]*\btest\b[^\]]*|(?:\w+::)*test(?:\([^\]]*\))?)\]", bare
    ):
        if re.search(r"not\(\s*test", mark[0]):
            continue
        at = mark.end()
        while at < len(bare) and bare[at] not in ";{":
            at = _closing(bare, at + 1) if bare[at] in "([" else at + 1
        spans.append((mark.start(), _closing(bare, at + 1) if bare[at : at + 1] == "{" else at + 1))
    return spans


def _names_of_command(bare: str) -> set[str]:
    """What this file calls a `Command` that starts programs; clap's type of that name starts none."""
    names = {"StdCommand", "TokioCommand"}
    clap = re.search(r"\buse clap::(?:\{[^;]*\bCommand\b(?! as)[^;]*\}|Command)\s*;", bare)
    process = re.search(
        r"\bprocess::(?:\{[^;]*\bCommand\b(?! as)[^;]*\}|Command)\s*;|\bprocess::\*", bare
    )
    if process or not clap:
        names.add("Command")
    names.update(re.findall(r"(?<!\w)Command as (\w+)", bare))
    return names


def starts(source: str) -> list[tuple[int, str]]:
    """The line and the text of each start of a program or search of `PATH` that is not the module's."""
    plain, bare = _masked(source)
    tests = _test_code(bare)
    names = "|".join(sorted(_names_of_command(bare)))
    found = []
    pattern = rf"(?P<path>(?:\w+::)*)\b(?:(?P<type>{names})|(?P<full>(?<=process::)Command))::new\b\s*(?P<call>\()?"
    for match in re.finditer(pattern, bare):
        if match["path"].startswith("clap::"):
            continue
        if not match["call"]:
            text = "Command::new as a function"
            if re.search(
                r"programs::\w+\([^;]*\)\s*\.map\(\s*$",
                bare[max(0, match.start() - 200) : match.start()],
            ):
                continue
        else:
            text = " ".join(plain[match.end() : _closing(bare, match.end()) - 1].split()).rstrip(
                ","
            )
            if FROM_MODULE.match(text.lstrip("&")):
                continue
        found.append((match.start(), text))
    found += [(match.start(), "split_paths") for match in re.finditer(r"\bsplit_paths\b", bare)]
    found += [(match.start(), match[0].rstrip("( \n")) for match in RAW.finditer(bare)]
    return [
        (source.count("\n", 0, at) + 1, text)
        for at, text in sorted(found)
        if not any(start <= at < end for start, end in tests)
    ]


def _sources() -> list[str]:
    listed = subprocess.run(
        ["git", "-C", str(ROOT), "ls-files", "*.rs"], check=True, capture_output=True, text=True
    ).stdout
    test_file = re.compile(
        r"(?:^|/)(?:tests|examples|benches|eval)/|_tests?\.rs$|/tests?\.rs$|/(?:test_home|update_e2e)\.rs$"
    )
    return [name for name in listed.splitlines() if name != MODULE and not test_file.search(name)]


def _found() -> dict[tuple[str, str], list[int]]:
    found: dict[tuple[str, str], list[int]] = {}
    for name in _sources():
        for line, text in starts((ROOT / name).read_text(encoding="utf-8")):
            found.setdefault((name, text), []).append(line)
    return found


def test_every_start_of_a_program_uses_the_lookup_or_is_listed():
    found = _found()
    new = [
        f"{name}:{','.join(map(str, lines))}: {text}"
        for (name, text), lines in found.items()
        if len(lines) > KNOWN.get((name, text), (0, ""))[0]
    ]
    assert not new, (
        "start these with ragon_safegit::programs, or list why their file is settled:\n"
        + "\n".join(new)
    )
    gone = [key for key, (count, _) in KNOWN.items() if len(found.get(key, [])) < count]
    assert not gone, f"no longer in the sources, take them off the list: {gone}"


def test_a_bare_name_is_never_listed():
    for (name, text), (_, why) in KNOWN.items():
        assert why, (name, text)
        assert not re.match(r'^&?"(?!/)', text), f"{name}: {text}"


def test_a_start_of_a_looked_up_file_keeps_what_the_lookup_holds():
    """Only the module's own `Given` starts what it found: it holds a script open and carries a refusal."""
    for lost in ("chosen(value, folder)?", 'find("git")?', 'start("git")', "given(program)?"):
        call = f"Command::new(ragon_safegit::programs::{lost})"
        assert [line for line, _ in starts(f"fn f() {{\n    {call};\n}}\n")] == [2], lost


def test_the_settings_of_a_command_start_nothing():
    """What `configure` hands out is the bare command: a start there would let go of a script."""
    does = re.compile(r"\.(?:spawn|status|output|exec|args?)\s*\(")
    found = []
    for name in _sources():
        source = (ROOT / name).read_text(encoding="utf-8")
        bare = _masked(source)[1]
        for call in re.finditer(r"\.configure\s*\(", bare):
            if does.search(bare, call.end(), _closing(bare, call.end())):
                found.append(f"{name}:{source.count(chr(10), 0, call.start()) + 1}")
    assert not found, found


def test_this_programs_own_path_never_becomes_a_bare_name():
    """A program that cannot name itself starts nothing and writes no command line for later."""
    bare = re.compile(
        r'current_exe\(\)[^;]*?unwrap_or(?:_else)?\([^;]*?(?:"ragon[^"/]*"|name\.into)'
    )
    found = []
    for name in _sources():
        source = (ROOT / name).read_text(encoding="utf-8")
        plain, bare_text = _masked(source)
        tests = _test_code(bare_text)
        for match in bare.finditer(plain):
            if not any(start <= match.start() < end for start, end in tests):
                found.append(f"{name}:{source.count(chr(10), 0, match.start()) + 1}")
    assert not found, found


def test_a_new_start_is_found():
    module = (
        'let a = ragon_safegit::programs::start("git");\n'
        'let b = Command::new(ragon_safegit::programs::system("tar.exe"));'
    )
    assert starts("use std::process::Command;\n" + module) == []
    for new in (
        'Command::new("git")',
        "std::process::Command::new(program)",
        "tokio::process::Command::new(&argv[0])",
        "std::env::split_paths(&path)",
        "found.map(Command::new)",
        "portable_pty::CommandBuilder::new(shell)",
    ):
        assert [line for line, _ in starts(f"fn f() {{\n    {new};\n}}\n")] == [2], new
    assert starts("use std::process::Command as Start;\nfn f() { Start::new(name); }\n") == [
        (2, "name")
    ]
    # Text, tests and the argument parser's commands start nothing.
    assert starts('// Command::new("git")\nconst A: &str = "Command::new(x)";\n') == []
    assert (
        starts('#[cfg(test)]\nmod tests {\n    fn f() { std::process::Command::new("git"); }\n}\n')
        == []
    )
    assert starts('use clap::{Arg, Command};\nfn f() { Command::new("ragon"); }\n') == []
