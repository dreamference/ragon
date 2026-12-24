export interface SshConnection {
  alias: string;
  enabled: boolean;
  /** Taken off the list with Remove; it stays in OpenSSH's own files and can be shown again. */
  removed?: true;
  endpoint: { hostname: string; user: string; port: string; proxyJump?: string } | null;
}
