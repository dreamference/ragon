"""Small TLS IMAP peer for the Google service container smoke test."""

import base64
import socketserver
import ssl
import sys
from typing import Final

ACCOUNT: Final[str] = "mailbox@example.invalid"
ACCESS: Final[str] = "synthetic-imap-access"
QUERY: Final[str] = "subject:résumé"
SUBJECT: Final[str] = "A fixture message"
BODY: Final[str] = "This body was read from the IMAP fixture."
MESSAGE_ID: Final[str] = "9001"
HEADERS: Final[bytes] = (
    f"From: sender@example.invalid\r\nTo: {ACCOUNT}\r\n"
    f"Subject: {SUBJECT}\r\nDate: Tue, 1 Dec 2026 12:00:00 +0000\r\n\r\n"
).encode()


class Mailbox(socketserver.StreamRequestHandler):
    """Serve one message using the Gmail IMAP commands exercised by the CLI."""

    def handle(self) -> None:
        self.connection.settimeout(10)
        self.wfile.write(b"* OK IMAP fixture ready\r\n")
        authenticated = False
        selected = False
        while line := self.rfile.readline():
            tag, command = line.strip().split(b" ", 1)
            reply = b"OK done"
            if command == b"CAPABILITY":
                self.wfile.write(b"* CAPABILITY IMAP4rev1 AUTH=XOAUTH2\r\n")
            elif command == b"AUTHENTICATE XOAUTH2":
                self.wfile.write(b"+ \r\n")
                expected = f"user={ACCOUNT}\x01auth=Bearer {ACCESS}\x01\x01".encode()
                authenticated = base64.b64decode(self.rfile.readline()) == expected
                if not authenticated:
                    reply = b"NO [AUTHENTICATIONFAILED] fixture account refused"
            elif command.startswith(b"LIST ") and authenticated:
                self.wfile.write(b'* LIST (\\All) "/" "Fixture Mail"\r\n')
            elif command == b'EXAMINE "Fixture Mail"' and authenticated:
                self.wfile.write(b"* 1 EXISTS\r\n")
                selected = True
            elif command.startswith(b"UID ") and selected:
                reply = self.uid(command)
            elif command == b"CLOSE" and selected:
                selected = False
            elif command == b"LOGOUT":
                self.wfile.write(b"* BYE fixture closing\r\n" + tag + b" OK logged out\r\n")
                return
            else:
                reply = b"BAD unsupported fixture command"
            self.wfile.write(tag + b" " + reply + b"\r\n")

    def uid(self, command: bytes) -> bytes:
        """Reply to the expected query and return the selected message's metadata or body."""
        search = b"UID SEARCH CHARSET UTF-8 X-GM-RAW {"
        if command.startswith(search) and command.endswith(b"}"):
            size = int(command[len(search) : -1])
            self.wfile.write(b"+ send literal\r\n")
            query = self.rfile.read(size)
            if self.rfile.readline() != b"\r\n":
                return b"BAD invalid query literal"
            self.wfile.write(b"* SEARCH 7\r\n" if query == QUERY.encode() else b"* SEARCH\r\n")
        elif command == f"UID SEARCH X-GM-MSGID {MESSAGE_ID}".encode():
            self.wfile.write(b"* SEARCH 7\r\n")
        elif command == b"UID FETCH 7 (X-GM-MSGID BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE)])":
            self.fetch(b"BODY[HEADER.FIELDS (FROM SUBJECT DATE)]", HEADERS)
        elif command == b"UID FETCH 7 (X-GM-MSGID BODY.PEEK[])":
            self.fetch(b"BODY[]", HEADERS + BODY.encode() + b"\r\n")
        else:
            return b"BAD unsupported fixture UID command"
        return b"OK done"

    def fetch(self, field: bytes, payload: bytes) -> None:
        """Write one FETCH response including its literal byte count."""
        prefix = f"* 1 FETCH (UID 7 X-GM-MSGID {MESSAGE_ID} ".encode()
        self.wfile.write(prefix + field + b" {%d}\r\n" % len(payload) + payload + b")\r\n")


def main() -> None:
    """Listen only in the disposable container's network."""
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(sys.argv[1], sys.argv[2])
    with socketserver.TCPServer(("", 993), Mailbox) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        print("IMAP fixture ready", flush=True)
        server.serve_forever()


if __name__ == "__main__":
    main()
