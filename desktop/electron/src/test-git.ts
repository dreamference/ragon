/** Keep automatic maintenance from writing into a scratch repository during fixture cleanup. */
export function fixtureGitArgs(args: string[]): string[] {
  return ["-c", "maintenance.auto=false", "-c", "gc.auto=0", ...args];
}
