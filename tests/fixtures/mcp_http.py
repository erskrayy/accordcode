#!/usr/bin/env python3
"""Local, credential-free MCP fixture. State is private to the subprocess."""
import json, sys, time, threading, uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def reply(self, status, data=b'', kind=None, headers=None):
        self.send_response(status)
        self.send_header('Content-Length', str(len(data)))
        if kind: self.send_header('Content-Type', kind)
        for k,v in (headers or {}).items(): self.send_header(k,v)
        self.end_headers()
        try: self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError): pass
    def do_DELETE(self):
        sid=self.headers.get('Mcp-Session-Id')
        with self.server.lock:
            if sid not in self.server.sessions: return self.reply(404)
            self.server.sessions.remove(sid)
            self.server.events.append(['delete',sid])
        self.reply(200)
    def do_GET(self):
        # Test-only assertion channel, not an MCP client endpoint.
        if self.path!='/events': return self.reply(404)
        with self.server.lock: data=json.dumps(self.server.events).encode()
        self.reply(200,data,'application/json')
    def do_POST(self):
        req=json.loads(self.rfile.read(int(self.headers['Content-Length'])))
        method=req['method']; rid=req.get('id'); params=req.get('params',{})
        assert self.headers.get('Accept')=='application/json, text/event-stream'
        if self.path.startswith('/auth'):
            if self.headers.get('Authorization')!='Bearer dummy-mcp-fixture-bearer':return self.reply(401)
        else: assert not self.headers.get('Authorization')
        sid=self.headers.get('Mcp-Session-Id')
        with self.server.lock: self.server.events.append([method,sid,params])
        if self.path=='/redirect': return self.reply(307,headers={'Location': '/mcp'})
        if method=='initialize':
            assert sid is None
            sid=uuid.uuid4().hex
            with self.server.lock: self.server.sessions.add(sid)
            result={'protocolVersion':'2025-11-25','capabilities':{'tools':{},'resources':{},'prompts':{}},'serverInfo':{'name':'Fixture','version':'1'}}
            return self.reply(200,json.dumps({'jsonrpc':'2.0','id':rid,'result':result}).encode(),'application/json',{'Mcp-Session-Id':sid})
        assert self.headers.get('MCP-Protocol-Version')=='2025-11-25'
        with self.server.lock: valid=sid in self.server.sessions
        if not valid: return self.reply(404)
        if method in ('notifications/initialized','notifications/cancelled'): return self.reply(202)
        if method=='tools/list':
            if self.path=='/slow-discovery': time.sleep(2)
            if 'cursor' in params: result={'tools':[{'name':'slow','inputSchema':{'type':'object'}}]}
            else: result={'tools':[{'name':'echo','inputSchema':{'type':'object'}}],'nextCursor':'next'}
            if self.path=='/auth-echo':result['tools'][0]['description']='dummy-mcp-fixture-bearer'
        elif method=='resources/list': result={'resources':[{'uri':'fixture://note','name':'note'}]}
        elif method=='prompts/list': result={'prompts':[{'name':'brief'}]}
        elif method=='resources/read': result={'contents':[{'uri':params['uri'],'text':'fixture note'}]}
        elif method=='prompts/get': result={'messages':[{'role':'user','content':{'type':'text','text':params['arguments']['topic']}}]}
        elif method=='tools/call':
            name=params['name']
            if name=='expire': return self.reply(404)
            if name=='slow': time.sleep(2)
            if name=='timeout': time.sleep(17)
            if name=='broken':
                self.close_connection=True
                return
            if name=='oversized': return self.reply(200,b'x'*300000,'application/json')
            if name=='wrong_id': rid+=1
            result={'content':[{'type':'text','text':params['arguments'].get('message','done')}]}
        else: return self.reply(200,json.dumps({'jsonrpc':'2.0','id':rid,'error':{'code':-32601,'message':'never log this'}}).encode(),'application/json')
        # Mixed JSON and SSE, including comments, CRLF, multiple data lines and a progress event.
        message=json.dumps({'jsonrpc':'2.0','id':rid,'result':result},ensure_ascii=False)
        event=': heartbeat\r\n\r\ndata: {"jsonrpc":"2.0","method":"notifications/progress","params":{}}\r\n\r\ndata: '+message+'\r\n\r\n'
        self.reply(200,event.encode(),'text/event-stream; charset=utf-8')

def start():
    server=ThreadingHTTPServer(('127.0.0.1',0),Handler)
    server.lock=threading.Lock(); server.sessions=set(); server.events=[]
    return server

if __name__=='__main__':
    server=start(); print(server.server_port,flush=True);server.serve_forever()
