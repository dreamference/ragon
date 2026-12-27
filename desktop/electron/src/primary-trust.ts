// Whether a certificate is that of the primary a client means (tracker #2522): the desktop's side of the
// launcher's rule (ragon-rs/remote-node/src/primary_trust.rs, dreamference/node/primary_trust.py).
//
// The authority of a cluster signs a certificate for every machine of it, and a former primary keeps
// the one it had, with the role and with the cluster's own name. So neither the signature, nor the role,
// nor the name asked for is enough: the certificate has to name the id of that one primary.

import tls from "node:tls";

import { ADMIN_TEXT } from "./admin-text";

/** Names a primary in the certificate of its door (`PRIMARY_ORGANIZATION`). */
const PRIMARY_ORGANIZATION = "ragon-primary";
/** A node id that can stand in a certificate (`cluster_certificate::node_name`). */
const NODE_ID = /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/i;
const LOOPBACK = /^(localhost|127(\.\d+){3}|\[::1\])$/;

/** Whether `url` is the address of a door (`pin::is_door`); at an overlay name the pin alone counts. */
export function isDoor(url: URL): boolean {
  return url.protocol === "https:" && url.port === "" && !/\.netbird\.selfhosted\.?$/.test(url.hostname);
}

/** Whom a connection is meant for. */
export interface PrimaryTrust {
  /** The authority (PEM). */
  ca: string;
  /** The id of the pinned primary; null where none is known. */
  node: string | null;
  /** The authority was named by the person, not taken from the pin store. */
  operatorCa?: boolean;
}

/**
 * A certificate whose signature is already known to be good. A machine's own authority, at the model
 * port, signs certificates with no role and no node name: they pass unless shown at the door.
 */
export function isThatPrimary(link: tls.TLSSocket, node: string | null, atDoor: boolean): boolean {
  const shown: unknown = link.getPeerCertificate().subject?.O;
  const roles = shown === undefined ? [] : [shown].flat();
  if (roles.some((role) => role !== PRIMARY_ORGANIZATION)) return false;
  if (node === null || (!atDoor && roles.length === 0)) return true;
  return NODE_ID.test(node) &&
    link.getPeerX509Certificate()?.checkHost(`${node}.node.ragon.internal`, { subject: "never", wildcards: false }) !== undefined;
}

/**
 * A connection to `url` for one client. `proven` settles before anything may be written on `socket`:
 * it resolves only when the certificate chains to the authority, carries the dialled name and is the
 * pinned primary's. On a refusal the socket is destroyed.
 */
export function primarySocket(url: URL, trust: PrimaryTrust): { socket: tls.TLSSocket; proven: Promise<void> } {
  const host = url.hostname.replace(/^\[|\]$/g, "");
  const options: tls.ConnectionOptions = { host, port: Number(url.port || 443), ca: [trust.ca], rejectUnauthorized: true };
  if (!/^[0-9.]+$/.test(host) && !host.includes(":")) options.servername = host;
  // The machine's own loopback is no door to another primary: it acts as it did.
  const atDoor = !trust.operatorCa && isDoor(url) && !LOOPBACK.test(url.hostname);
  const socket = tls.connect(options);
  const proven = new Promise<void>((resolve, reject) => {
    const refuse = (message: string) => {
      reject(Object.assign(new Error(message), { code: "PIN_MISMATCH" }));
      socket.destroy();
    };
    // Stays for the life of the socket: an error nobody else listens for would end the app.
    socket.on("error", (error) => {
      const code = (error as NodeJS.ErrnoException).code ?? "";
      const said = /CERT|SELF_SIGNED|UNABLE_TO|ERR_TLS|HOSTNAME/i.test(code) ? ADMIN_TEXT["admin.badPin"] : ADMIN_TEXT["admin.unreachable"];
      reject(Object.assign(new Error(said), { code }));
    });
    socket.once("close", () => reject(new Error(ADMIN_TEXT["admin.unreachable"])));
    socket.once("secureConnect", () => {
      if (!socket.authorized || !isThatPrimary(socket, trust.node, atDoor)) return refuse(ADMIN_TEXT["admin.badPin"]);
      resolve();
    });
  });
  return { socket, proven };
}
