import fs from "node:fs";
import path from "node:path";
import { powerMonitor, powerSaveBlocker } from "electron";

type WatchPower = (changed: (external: boolean) => void) => () => void;

/**
 * Linux has no Electron AC events. Plugged in means a system supply that reports itself online, or no
 * battery of the system at all: a desktop computer lists nothing here, or only ports and peripherals.
 */
export function linuxOnExternalPower(root = "/sys/class/power_supply"): boolean {
  let names: string[];
  try {
    names = fs.readdirSync(root);
  } catch (error) {
    // A kernel without the folder knows no battery either; one that cannot be read tells nothing.
    return (error as NodeJS.ErrnoException).code === "ENOENT";
  }
  let battery = false;
  for (const name of names) {
    const read = (file: string) => fs.readFileSync(path.join(root, name, file), "utf8").trim();
    try {
      if (fs.existsSync(path.join(root, name, "scope")) && read("scope") === "Device") continue;
      const type = read("type");
      if (type === "Battery") battery = true;
      else if (/^(Mains|USB(?:_C|_PD|_PD_DRP)?|Wireless)$/.test(type) && read("online") === "1") return true;
    } catch {
      // It may be the battery: without a supply that is online, the power is unknown.
      battery = true;
    }
  }
  return !battery;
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
  private wanted = false;
  private unwatch: (() => void) | null = null;
  private blocker: number | null = null;

  constructor(private readonly enabled: () => boolean, private readonly watchPower: WatchPower) {}

  get available(): boolean {
    return ["darwin", "win32", "linux"].includes(process.platform) && this.enabled();
  }

  setPreference(enabled: boolean): void {
    this.wanted = enabled;
    this.followSwitch();
  }

  /** Holds or releases as the release switch and the preference say now. */
  followSwitch(): void {
    if (this.wanted && this.available) {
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
