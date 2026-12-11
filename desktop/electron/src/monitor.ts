// The node monitor's chip (MONITORING §5.1): the main process reads `GET /api/monitor/status` from
// `ragon web` on this machine (loopback, port 3100, the route the web page's JSON comes from) and
// answers the chip's state and the items that are not ok. Nothing here is an app-server request,
// so ragon-rs/web/policy.json (which vets those) is not asked; the window's one channel carries
// only the message type `monitor/status`. No Electron here, so this tests on its own.

export const MONITOR_URL = "http://127.0.0.1:3100/api/monitor/status";
/** The status page the chip opens. */
export const MONITOR_PAGE = "http://127.0.0.1:3100/status";

import { readMonitor } from "../../shared/monitor";
export { chipFrom, type MonitorChip, type MonitorState } from "../../shared/monitor";

export const monitorChip = (fetcher: typeof fetch) => readMonitor(fetcher, MONITOR_URL);
