export interface SshConnection {
  alias: string;
  enabled: boolean;
  endpoint: { hostname: string; user: string; port: string; proxyJump?: string } | null;
}
