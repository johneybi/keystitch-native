from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import json
import time
import secrets
import threading

ROOT = Path(__file__).resolve().parent
TOKEN = secrets.token_urlsafe(24)
STATE = ROOT / 'test-arm.txt'
guard = threading.Lock()
active = None

def write_arm(data, expiry=0):
    temp = ROOT / 'test-arm.next'
    if data:
        value = f"{data['id']} {data['mode']} {data['rounds']} {data['gap']} {expiry}\n"
    else:
        value = ''
    temp.write_text(value)
    temp.replace(STATE)

write_arm(None)
print("Local Virtual HID test server", flush=True)

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.split('?', 1)[0] != '/':
            self.send_error(404)
            return
        body = (ROOT / 'test.html').read_text().replace('__TOKEN__', TOKEN).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'text/html; charset=utf-8')
        self.send_header('Content-Length', str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        if self.path not in ('/result','/arm','/heartbeat','/stop'):
            self.send_error(404)
            return
        try:
            size = int(self.headers.get('Content-Length', '0'))
            if not 0 < size <= 8192:
                raise ValueError()
            data = json.loads(self.rfile.read(size))
            if self.path != '/result':
                global active
                if data.get('token') != TOKEN:
                    raise ValueError()
                with guard:
                    if self.path == '/arm':
                        if data['mode'] not in ('caps','ctrl-space','lang1','right-command','f19','fn-f19') or data['rounds'] not in (1,3,25) or data['gap'] not in (0,20,50,100,200):
                            raise ValueError()
                        active = dict(id=secrets.token_hex(8),mode=data['mode'],rounds=data['rounds'],gap=data['gap'])
                        write_arm(active)
                        result = json.dumps({'id':active['id']}).encode()
                    elif self.path == '/heartbeat':
                        if not active or data.get('id') != active['id']:
                            raise ValueError()
                        write_arm(active, int(time.time()*1000)+750 if data['focused'] is True else 0)
                        result = b'{}'
                    else:
                        active = dict(id='stop', mode='stop',rounds=0,gap=0)
                        write_arm(active)
                        result = b'{}'
                self.send_response(200)
                self.send_header('Content-Type','application/json')
                self.send_header('Content-Length',str(len(result)))
                self.end_headers()
                self.wfile.write(result)
                return
            if data['browser'] not in ('safari','chrome'):
                raise ValueError()
            if data.get('kind') == 'pointer':
                keys = ('button','command','shift','option','control')
                if data['button'] not in range(5) or not all(type(data[k]) is bool for k in keys[1:]):
                    raise ValueError()
                report = {k: data[k] for k in ('kind','browser',*keys)}
                report['time'] = time.time()
            else:
                if data['ime'] not in ('apple','gureum'):
                    raise ValueError()
                if data['mode'] not in ('caps','ctrl-space','lang1','right-command','f19','fn-f19') or data['rounds'] not in (1,3,25):
                    raise ValueError()
                expected = '가나abc' * data['rounds']
                reverse = 'rksk뮻' * data['rounds']
                if data['expected'] != expected or set(data['results']) != {'textarea','editable'}:
                    raise ValueError()
                if any(not isinstance(v,str) or len(v)>500 for v in data['results'].values()):
                    raise ValueError()
                report = dict(data, time=time.time(), matches={k: v in (expected, reverse) for k,v in data['results'].items() if v}, orientation={k: ('abc' if v==expected else 'korean' if v==reverse else 'mismatch') for k,v in data['results'].items() if v})
        except (ValueError, TypeError, KeyError):
            self.send_error(400)
            return
        with (ROOT / 'results.jsonl').open('a') as f:
            f.write(json.dumps(report, ensure_ascii=False)+'\n')
        self.send_response(204)
        self.end_headers()

ThreadingHTTPServer(('127.0.0.1', 49174), Handler).serve_forever()
