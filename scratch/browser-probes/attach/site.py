# usage: python3 site.py <port>  -- test pages: / (form with address+password fields, download link), /d (attachment), /api
import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self,*a): pass
    def do_GET(self):
        if self.path.startswith('/d'):
            self.send_response(200); self.send_header('Content-Type','application/octet-stream'); self.send_header('Content-Disposition','attachment; filename="probe.bin"'); self.end_headers(); self.wfile.write(b'x'*100); return
        if self.path.startswith('/api'):
            self.send_response(200); self.send_header('Content-Type','text/plain'); self.end_headers(); self.wfile.write(b'api-real'); return
        self.send_response(200); self.send_header('Content-Type','text/html'); self.end_headers()
        self.wfile.write(b'''<html><body><a id=dl href="/d">download</a>
<form autocomplete=on><input id=name name=name autocomplete="name"><input id=street name=street autocomplete="street-address"><input id=city name=city autocomplete="address-level2"><input id=zip name=zip autocomplete="postal-code"><input id=email name=email autocomplete="email"><input id=pw type=password name=pw autocomplete="current-password"></form>
<script>fetch('/api').then(r=>r.text()).then(t=>document.title=t)</script></body></html>''')
http.server.ThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), H).serve_forever()
