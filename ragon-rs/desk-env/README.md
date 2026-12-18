# Desk environment commands

Copy `bin/` into the release bundle with its executable bit and relative
symlinks intact. The launchers locate their runtimes relative to this directory.

| Bundle path | Contents |
| --- | --- |
| `bin/` | The command names and their shared dispatcher |
| `python/bin/python3` (`python/python.exe` on Windows) | Relocatable Python with the pinned wheels installed in its normal site-packages. Remove the runtime's build-time pip and ensurepip before packaging. |
| `extra/` | Optional additional Python packages installed by `ragon desk add` |
| `node/bin/node` (`node/node.exe` on Windows) | Node runtime when the Node pack is included |
| `node/node_modules/` | Pinned Node packages and their installed manifests |
| `office/soffice`, `office/LibreOffice.AppImage`, `office/LibreOffice.app` or `office/program/soffice.exe` | Optional packed office suite; macOS also finds `~/Applications` and `/Applications`, Windows `%LOCALAPPDATA%\Programs\LibreOffice` and the Program Files folders |
| `memory-cap` | Optional text file containing the default Python memory cap, such as `512M` |

For Windows, compile `bin/desk-tool-win.c` as a Unicode console executable
(`cl /nologo /W4 /O2 desk-tool-win.c` or a MinGW compiler with `-municode`).
Place copies in `bin/` named `python3.exe`, `python.exe`, `pip.exe`, `uv.exe`,
`soffice.exe`, `pdftoppm.exe`, `pdftocairo.exe`, `pdfinfo.exe`, `pdftotext.exe`,
`node.exe`, `npm.exe` and `npx.exe`. Include the Python dispatcher modules.
The Python distribution must support the standard `-I -S` startup and standard
library lookup. The POSIX shell launcher and symlinks are only needed on
macOS and Linux.

`pip install`, `python3 -m pip install`, `uv pip install` and `npm install` acknowledge already-installed
packages from bundle metadata. Python accepts plain names and version
constraints. Node accepts names and exact versions. Options, paths, URLs,
extras and requirement files are refused. No installer is called and there
are no registry requests or lifecycle scripts. With the Node pack, `npx`
runs a bundled package's declared, same-name executable. `node` sets
`NODE_PATH` to the bundled modules for CommonJS lookup.

Run `python3 --memory-cap 512M script.py` to set the limit for one invocation.
On Linux nodes the default and maximum are 4 GiB. Elsewhere Python is uncapped
unless a size is configured or passed. Native and fallback converters share
`.conversion.lock` in the bundle root. Setup must create this file ahead
of time; conversions open it read-only so the bundle directory and runtimes
can be mounted read-only. Keep the same lock file across concurrent
conversions. Each conversion gets 1 GiB and 60 seconds once it holds the
lock, supervised so killing the caller's process group tears down the
conversion and cleans up before releasing the lock. Linux uses a user scope
(`MemoryMax=1G`, `RuntimeMaxSec=60s`) when available and falls back to an
address-space limit; macOS skips `RLIMIT_AS` and enforces the lock and
60-second supervisor limit. Windows uses a Job Object. LibreOffice gets a
fresh profile for each invocation.

The shims do not fetch dependencies. Python, Node and native document tools
run inside the desk thread's sandbox, which governs network access for code
and documents supplied to those tools. In the absence of Poppler on the
host's absolute PATH, the PDF shims use the bundled libraries.

`python3 bin/desk_tool.py _office_setup [--yes] [--airgapped] [installer]` installs the suite per user on macOS and Windows: the official disk image copied into `~/Applications`, the official installer run per user. It asks first (`--yes` is the caller's recorded consent), checks the pinned sha256 before opening anything, and refuses without a pin. Addresses and hashes are in `bin/desk_office_pins.py`. The user's command is `ragon desk setup --office [--yes] [installer]` (`ragon-rs/desk/src/setup.rs`): it reads `/airgapped` itself (never from a flag), asks the consent sentence (`_office_consent`) at a terminal or takes `--yes` from the Work view's own dialog, and installs nothing on any other answer.
