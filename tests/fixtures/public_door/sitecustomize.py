"""Every Python of the rig's primary sleeps by a length, not until a time.

`time.sleep` waits until a time of the monotonic clock. libfaketime, which moves the primary's clock,
rewrites that time and now and then makes an invalid one of it: the sleep ends with `EINVAL`.
"""

import select
import time


def _sleep(seconds: float) -> None:
    select.select([], [], [], seconds)


time.sleep = _sleep
