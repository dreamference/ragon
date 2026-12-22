import fs from "node:fs";
import path from "node:path";
import { powerMonitor, powerSaveBlocker } from "electron";
import { parse } from "smol-toml";

export function remoteSessionsEnabled(home: string | null): boolean {
  if (home === null) return false;
  try {
    const features = parse(fs.readFileSync(path.join(home, "config.toml"), "utf8")).features;
    return features !== null && typeof features === "object" && "remote_sessions" in features
      && features.remote_sessions === true;
  } catch {
    return false;
  }
}

type WatchPower = (changed: (external: boolean) => void) => () => void;

/** Linux has no Electron AC events. Only a system supply that reports itself online counts. */
export function linuxOnExternalPower(root = "/sys/class/power_supply"): boolean {
  try {
    return fs.readdirSync(root).some((name) => {
      const read = (file: string) => fs.readFileSync(path.join(root, name, file), "utf8").trim();
      try {
        if (!/^(Mains|USB(?:_C|_PD|_PD_DRP)?|Wireless)$/.test(read("type"))) return false;
        const scope = path.join(root, name, "scope");
        return (!fs.existsSync(scope) || read("scope") !== "Device") && read("online") === "1";
      } catch {
        return false;
      }
    });
  } catch {
    return false;
  }
}

export const watchExternalPower: WatchPower = (changed) => {
  if (process.platform === "linux") {
    const sample = () => changed(linuxOnExternalPower());
    sample();
    const timer = setInterval(sample, 5000);
    timer.unref();
    powerMonitor.on("resume", sample);
    return () => {
      clearInterval(timer);
      powerMonitor.removeListener("resume", sample);
    };
  }
  const sample = () => changed(!powerMonitor.isOnBatteryPower());
  const pluggedIn = () => changed(true);
  const unplugged = () => changed(false);
  powerMonitor.on("on-ac", pluggedIn);
  powerMonitor.on("on-battery", unplugged);
  powerMonitor.on("resume", sample);
  sample();
  return () => {
    powerMonitor.removeListener("on-ac", pluggedIn);
    powerMonitor.removeListener("on-battery", unplugged);
    powerMonitor.removeListener("resume", sample);
  };
};

/** Holds its own blocker so unplugging only releases the idle hold, even during a turn. */
export class RemoteAwake {
  readonly available: boolean;
  private unwatch: (() => void) | null = null;
  private blocker: number | null = null;

  constructor(enabled: boolean, private readonly watchPower: WatchPower) {
    this.available = enabled && ["darwin", "win32", "linux"].includes(process.platform);
  }

  setPreference(enabled: boolean): void {
    if (enabled && this.available) {
      this.unwatch ??= this.watchPower((external) => this.update(external));
    } else {
      this.unwatch?.();
      this.unwatch = null;
      this.update(false);
    }
  }

  private update(external: boolean): void {
    if (external && this.blocker === null) {
      this.blocker = powerSaveBlocker.start("prevent-app-suspension");
    } else if (!external && this.blocker !== null) {
      powerSaveBlocker.stop(this.blocker);
      this.blocker = null;
    }
  }
}
