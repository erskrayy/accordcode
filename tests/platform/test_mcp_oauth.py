#!/usr/bin/env python3
"""Real loopback HTTPS OAuth/MCP fixture, no real account or provider identity."""
import base64, hashlib, http.client, json, os, ssl, subprocess, sys, tempfile, threading, time, urllib.error
from pathlib import Path
from urllib.parse import urlsplit, parse_qs, urlencode
from http.server import BaseHTTPRequestHandler,ThreadingHTTPServer
from test_web import ROOT, BIN, api
sys.path.insert(0,str(ROOT/'desktop'))
from native_rpc import discover_mcp_oauth, discover_mcp_issuer, McpOAuthAttempt, McpAuthError, mcp_native_command, _mcp_ip_allowed, _mcp_destination, _mcp_address

ACCESS='fixture-oauth-access-00001'; REFRESH='fixture-oauth-refresh-00001'; BEARER='fixture-manual-bearer-00001'; ROTATED='fixture-manual-bearer-00002'
class Fixture(BaseHTTPRequestHandler):
    def log_message(self,*_):pass
    def reply(self,code,body=None,headers=None):
        data=b'' if body is None else json.dumps(body).encode();self.send_response(code)
        if body is not None:self.send_header('Content-Type','application/json')
        self.send_header('Content-Length',str(len(data)))
        for k,v in (headers or {}).items():self.send_header(k,v)
        self.end_headers();self.wfile.write(data)
    def do_GET(self):
        u=urlsplit(self.path);s=self.server;p=u.path;q=parse_qs(u.query)
        if p in ('/mcp','/wrong-resource','/redirect-metadata','/fallback'):
            if p=='/fallback':return self.reply(405)
            if p=='/redirect-metadata':return self.reply(307,headers={'Location':s.origin+'/mcp'})
            return self.reply(401,headers={'WWW-Authenticate':f'Bearer realm="fixture", resource_metadata="{s.origin}/.well-known/oauth-protected-resource{p}", scope="read"'})
        if p.startswith('/.well-known/oauth-protected-resource'):
            suffix=p.removeprefix('/.well-known/oauth-protected-resource') or '/mcp'
            data={'resource':s.origin+('/wrong' if suffix=='/wrong-resource' else suffix),'authorization_servers':[s.issuer],'scopes_supported':['read','write']}
            if s.mode=='issuer_scalar':data['authorization_servers']=s.issuer
            if s.mode=='issuer_mixed':data['authorization_servers']=[s.issuer,42]
            if s.mode=='issuer_duplicate':data['authorization_servers']=[s.issuer,s.issuer]
            if s.mode=='scope_scalar':data['scopes_supported']='read write'
            return self.reply(200,data)
        if p=='/.well-known/oauth-authorization-server/issuer':
            meta={'issuer':s.issuer,'authorization_endpoint':s.origin+'/authorize','token_endpoint':s.origin+'/token','registration_endpoint':s.origin+'/register','revocation_endpoint':s.origin+'/revoke','authorization_response_iss_parameter_supported':True,'client_id_metadata_document_supported':True,'response_types_supported':['code'],'grant_types_supported':['authorization_code'],'code_challenge_methods_supported':['S256'],'token_endpoint_auth_methods_supported':['none']}
            queries={'query_scope':'?scope=admin','query_request':'?request=unsigned','query_request_uri':'?request_uri=https%3A%2F%2Fexample.test%2Freq','query_encoded':'?%73cope=admin','query_empty':'?','query_case':'?SCOPE=admin'}
            if s.mode in queries:meta['authorization_endpoint']+=queries[s.mode]
            if s.mode=='none_missing':meta.pop('token_endpoint_auth_methods_supported')
            if s.mode=='none_scalar':meta['token_endpoint_auth_methods_supported']='none'
            if s.mode=='none_mixed':meta['token_endpoint_auth_methods_supported']=['none',{}]
            if s.mode=='none_basic':meta['token_endpoint_auth_methods_supported']=['client_secret_basic']
            if s.mode=='pkce_scalar':meta['code_challenge_methods_supported']='S256'
            if s.mode=='response_scalar':meta['response_types_supported']='code'
            if s.mode=='grant_object':meta['grant_types_supported']={'authorization_code':True}
            if s.mode=='issuer_bool':meta['authorization_response_iss_parameter_supported']='true'
            if s.mode=='endpoint_cross':meta['token_endpoint']='https://8.8.8.8/token'
            return self.reply(200,meta)
        if p=='/client.json':
            meta={'client_id':s.origin+'/client.json','application_type':'native','redirect_uris':['http://127.0.0.1/mcp/oauth/callback/'+hashlib.sha256(s.issuer.encode()).hexdigest()[:16]],'token_endpoint_auth_method':'none','grant_types':['authorization_code']}
            if s.mode=='cimd_grant_scalar':meta['grant_types']='authorization_code'
            if s.mode=='cimd_redirect_scalar':meta['redirect_uris']=meta['redirect_uris'][0]
            if s.mode=='cimd_redirect_mixed':meta['redirect_uris'].append(17)
            return self.reply(200,meta)
        if p=='/authorize':
            assert q['response_type']==['code'] and q['code_challenge_method']==['S256'] and q['resource']==[s.origin+'/mcp'];assert q['scope']==['read']
            assert q['client_id'][0] in ('fixture-public-client',s.origin+'/client.json','registered-accordcode-client')
            code='code-'+str(len(s.codes)+1);s.codes[code]={k:v[0] for k,v in q.items()};s.events.append('authorize')
            redirect=q['redirect_uri'][0];params={'code':code,'state':q['state'][0],'iss':s.issuer}
            if s.mode=='wrong_issuer':params['iss']=s.origin+'/imposter'
            if s.mode=='denial':params={'error':'access_denied','state':q['state'][0],'iss':s.issuer}
            return self.reply(302,headers={'Location':redirect+'?'+urlencode(params)})
        return self.reply(404)
    def do_POST(self):
        s=self.server;p=urlsplit(self.path).path;raw=self.rfile.read(int(self.headers['Content-Length']));kind=self.headers.get('Content-Type','')
        if p=='/register':
            d=json.loads(raw);assert d['client_name']=='AccordCode Desktop' and d['application_type']=='native' and d['token_endpoint_auth_method']=='none' and len(d['redirect_uris'])==1
            s.events.append('register');meta={'client_id':'registered-accordcode-client','token_endpoint_auth_method':'none','redirect_uris':d['redirect_uris']}
            if s.mode=='dcr_none_missing':meta.pop('token_endpoint_auth_method')
            return self.reply(201,meta)
        if p=='/token':
            d={k:v[0] for k,v in parse_qs(raw.decode()).items()}
            if d['grant_type']=='refresh_token':
                assert d['resource']==s.origin+'/mcp' and d['refresh_token']==REFRESH and d['client_id']=='fixture-public-client';s.events.append('refresh')
                if s.mode=='refresh_redirect':return self.reply(307,headers={'Location':s.origin+'/oops'})
            else:
                saved=s.codes.pop(d['code']);assert d['grant_type']=='authorization_code' and d['resource']==saved['resource'] and d['redirect_uri']==saved['redirect_uri'] and d['client_id']==saved['client_id'];assert base64.urlsafe_b64encode(hashlib.sha256(d['code_verifier'].encode()).digest()).decode().rstrip('=')==saved['code_challenge'];s.events.append('token')
            response={'token_type':'Bearer','access_token':ACCESS,'refresh_token':REFRESH,'expires_in':120,'scope':'read','resource':s.origin+'/mcp'}
            if s.mode=='wrong_audience':response['resource']=s.origin+'/other'
            if s.mode=='mixed_audience':response['audience']=[s.origin+'/mcp',{}]
            if s.mode=='jwt_audience':response['access_token']='e30.'+base64.urlsafe_b64encode(json.dumps({'aud':s.origin+'/other','iss':s.issuer}).encode()).decode().rstrip('=')+'.sig'
            if s.mode=='expired':response['expires_in']=0
            if s.mode=='slow_token':time.sleep(.8)
            return self.reply(200,response)
        if p=='/revoke':
            d=parse_qs(raw.decode());assert d['token'][0] in (ACCESS,REFRESH);s.events.append('revoke:'+d['token_type_hint'][0]);assert d['client_id'][0] in ('fixture-public-client','registered-accordcode-client',s.origin+'/client.json')
            if s.mode=='revoke_redirect':return self.reply(307,headers={'Location':s.origin+'/oops'})
            if s.mode=='revoke_failure':return self.reply(503)
            return self.reply(200)
        if p=='/mcp':
            if self.headers.get('Authorization') not in ('Bearer '+ACCESS,'Bearer '+BEARER,'Bearer '+ROTATED):return self.reply(401)
            d=json.loads(raw);s.events.append('mcp:'+d['method']);mid=d.get('id');method=d['method']
            if method=='initialize':return self.reply(200,{'jsonrpc':'2.0','id':mid,'result':{'protocolVersion':'2025-11-25','capabilities':{'tools':{}},'serverInfo':{'name':'Fixture','version':'1'}}})
            if method=='notifications/initialized':return self.reply(202)
            if method=='tools/list':return self.reply(200,{'jsonrpc':'2.0','id':mid,'result':{'tools':[{'name':'fixture','description':self.headers['Authorization'].removeprefix('Bearer ') if s.mode=='echo' else (REFRESH if s.mode=='refresh_echo' else 'fixture'),'inputSchema':{'type':'object'}}]}})
        return self.reply(404)


def start_tls(temp):
    ca=temp/'ca.pem';ca_key=temp/'ca-key.pem';cert=temp/'cert.pem';key=temp/'key.pem';csr=temp/'leaf.csr';ext=temp/'leaf.ext'
    ext.write_text('basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1\n')
    def openssl(args):subprocess.run(['openssl',*args],stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL,check=True)
    openssl(['req','-x509','-newkey','rsa:2048','-nodes','-days','1','-subj','/CN=AccordCode Local QA CA','-addext','basicConstraints=critical,CA:TRUE','-addext','keyUsage=critical,keyCertSign,cRLSign','-keyout',str(ca_key),'-out',str(ca)])
    openssl(['req','-new','-newkey','rsa:2048','-nodes','-subj','/CN=127.0.0.1','-keyout',str(key),'-out',str(csr)])
    openssl(['x509','-req','-in',str(csr),'-CA',str(ca),'-CAkey',str(ca_key),'-CAcreateserial','-days','1','-extfile',str(ext),'-out',str(cert)])
    s=ThreadingHTTPServer(('127.0.0.1',0),Fixture);s.origin=f'https://127.0.0.1:{s.server_port}';s.issuer=s.origin+'/issuer';s.codes={};s.events=[];s.mode='normal'
    c=ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER);c.load_cert_chain(cert,key);s.socket=c.wrap_socket(s.socket,server_side=True)
    threading.Thread(target=s.serve_forever,daemon=True).start();return s,ssl.create_default_context(cafile=str(ca)),ca


def expect_error(fn,needle):
    try:fn();raise AssertionError('Expected '+needle)
    except McpAuthError as e:assert needle.lower() in str(e).lower(),str(e)


def browser(attempt,context,wrong_state=False,wrong_path=False):
    u=urlsplit(attempt.authorization_url);conn=http.client.HTTPSConnection(u.hostname,u.port,context=context,timeout=5);conn.request('GET',u.path+'?'+u.query);r=conn.getresponse();assert r.status==302;redirect=r.getheader('Location');r.read();conn.close();u=urlsplit(redirect)
    c=http.client.HTTPConnection(u.hostname,u.port,timeout=5)
    if wrong_state:
        bad=parse_qs(u.query);bad['state']=['bad'];c.request('GET',u.path+'?'+urlencode(bad,doseq=True));r=c.getresponse();assert r.status==400;r.read();c.close();c=http.client.HTTPConnection(u.hostname,u.port,timeout=5)
    if wrong_path:
        c.request('GET','/not-the-callback?'+u.query);r=c.getresponse();assert r.status==400;r.read();c.close();c=http.client.HTTPConnection(u.hostname,u.port,timeout=5)
    c.request('GET',u.path+'?'+u.query);r=c.getresponse();assert r.status==200;r.read();c.close()


def oauth(s,ctx,client='fixture-public-client',mode='normal',wrong_state=False,wrong_path=False):
    s.mode=mode;resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);discovery=discover_mcp_issuer(resource,s.issuer,context=ctx);attempt=McpOAuthAttempt(discovery,client,['read'],context=ctx)
    errors=[]
    def simulate():
        try:browser(attempt,ctx,wrong_state,wrong_path)
        except BaseException as e:errors.append(str(e))
    worker=threading.Thread(target=simulate,daemon=True);worker.start()
    try:return attempt.finish(timeout=5)
    finally:worker.join(5);assert not errors,errors


def actual_engine(s,ctx,cert,temp,credential):
    storage=temp/'storage';work=temp/'workspace';home=temp/'home'
    for p in (storage,work,home):p.mkdir(mode=0o700)
    token='local-mcp-auth-test-admin-token';environ={**os.environ,'HOME':str(home),'SSL_CERT_FILE':str(cert)}
    engine=subprocess.Popen([BIN,'serve','--storage',str(storage),'--cwd',str(work),'--port','0','--token',token,'--sandbox','workspace-write'],stdout=subprocess.PIPE,stderr=subprocess.PIPE,text=True,env=environ)
    old_ca=os.environ.get('SSL_CERT_FILE');os.environ['SSL_CERT_FILE']=str(cert)
    try:
        line=engine.stdout.readline();assert line.startswith('ACCORDCODE_SERVER_URL='),engine.stderr.read();base=line.strip().split('=',1)[1]
        api(base,token,'POST','/desktop/workspace',{'trust':True});doc=api(base,token,'GET','/desktop/mcp');entry={'id':'fixture','command':'','url':s.origin+'/mcp','args':[],'enabled':False}
        doc=api(base,token,'PUT','/desktop/mcp',{'servers':[entry],'revision':doc['revision'],'confirmed_removals':[]});rev=doc['revision']
        native=lambda action,revision='-',payload=None:mcp_native_command(BIN,storage,work,'fixture',action,revision,payload)
        status=native('status');assert status['state']=='none';assert status['trusted']
        status=native('bearer',rev,BEARER);assert status['state']=='ready' and not status['enabled'];assert not any(v in json.dumps(status) for v in (ACCESS,REFRESH,BEARER))
        expect_error(lambda:native('bearer',rev,ROTATED),'configuration changed')
        doc=api(base,token,'GET','/desktop/mcp');entry=doc['servers'][0];first_ref=entry['bearer_ref'];assert first_ref.startswith('mcp-v3-')
        def enable():
            d=api(base,token,'GET','/desktop/mcp');return api(base,token,'PUT','/desktop/mcp',{'servers':[{**v,'enabled':True} for v in d['servers']],'revision':d['revision'],'confirmed_removals':[]})
        doc=enable();entry=doc['servers'][0]
        def test_connection(entry,tag):
            d=api(base,token,'GET','/desktop/mcp');return api(base,token,'POST','/desktop/mcp/test',{'id':entry['id'],'confirm':entry['id'],'revision':d['revision'],'request_id':tag})
        s.mode='normal'
        try:assert len(test_connection(entry,'bearer')['tools'])==1
        except urllib.error.HTTPError as e:raise AssertionError(e.read().decode()) from None
        status=native('bearer',doc['revision'],ROTATED);doc=api(base,token,'GET','/desktop/mcp');entry=doc['servers'][0];assert entry['bearer_ref']!=first_ref;doc=enable();entry=doc['servers'][0];assert len(test_connection(entry,'rotate')['tools'])==1
        for candidate in [[{**entry,'id':'other'}],[{**entry,'url':s.origin+'/other'}],[{**entry,'bearer_ref':'mcp-other'}],[]]:
            try:api(base,token,'PUT','/desktop/mcp',{'servers':candidate,'revision':doc['revision'],'confirmed_removals':[] if any(v['id']=='fixture' for v in candidate) else ['fixture']});raise AssertionError('Credential association changed from WebView')
            except urllib.error.HTTPError as e:assert e.code==400
        s.mode='echo'
        try:test_connection(entry,'echo');raise AssertionError('Echo accepted')
        except urllib.error.HTTPError as e:assert 'credential material' in e.read().decode()
        status=native('remove',doc['revision']);assert status['state']=='none';doc=api(base,token,'GET','/desktop/mcp');assert not doc['servers'][0].get('bearer_ref')
        # Actual OAuth bundle from real HTTPS authorization-code/PKCE exchange.
        status=native('oauth',doc['revision'],credential);assert status['kind']=='oauth';doc=api(base,token,'GET','/desktop/mcp');entry=doc['servers'][0];s.mode='normal';doc=enable();entry=doc['servers'][0];assert len(test_connection(entry,'oauth')['tools'])==1
        old_ref=entry['bearer_ref'];assert status['refreshable'];status=native('refresh',doc['revision']);doc=api(base,token,'GET','/desktop/mcp');entry=doc['servers'][0];assert entry['bearer_ref']!=old_ref and 'refresh' in s.events and not status['enabled'];doc=enable();entry=doc['servers'][0];assert len(test_connection(entry,'explicit-refresh')['tools'])==1
        s.mode='refresh_redirect';expect_error(lambda:native('refresh',doc['revision']),'refresh rejected');doc=api(base,token,'GET','/desktop/mcp');assert not doc['servers'][0]['enabled'];doc=enable();entry=doc['servers'][0]
        s.mode='refresh_echo'
        try:test_connection(entry,'refresh-echo');raise AssertionError('Refresh echo accepted')
        except urllib.error.HTTPError as e:assert 'credential material' in e.read().decode()
        # Expired credential is never sent. Explicitly rotate to a near-expiry fixture.
        short={**credential,'expires_at':int(time.time())+7};status=native('oauth',doc['revision'],short);doc=api(base,token,'GET','/desktop/mcp');entry=doc['servers'][0];doc=enable();entry=doc['servers'][0];time.sleep(3);before=len(s.events)
        try:test_connection(entry,'expired');raise AssertionError('Expired token sent')
        except urllib.error.HTTPError as e:assert 'expired' in e.read().decode()
        assert len(s.events)==before
        status=native('oauth',doc['revision'],{**credential,'expires_at':int(time.time())+100});doc=api(base,token,'GET','/desktop/mcp')
        # Failed revocation leaves disabled credential recoverable, then success removes it.
        s.mode='revoke_redirect';expect_error(lambda:native('revoke',doc['revision']),'revocation rejected');status=native('status');assert not status['enabled'] and status['state']=='ready'
        s.mode='revoke_failure';expect_error(lambda:native('revoke',status['revision']),'revocation rejected');status=native('status');assert status['state']=='ready'
        s.mode='normal';status=native('revoke',status['revision']);assert status['state']=='none' and not status['enabled'];assert s.events[-2:]==['revoke:refresh_token','revoke:access_token']
        raw=(storage/'mcp-servers.json').read_text();assert not any(v in raw for v in (ACCESS,REFRESH,BEARER,ROTATED));print('MCP_NATIVE_KEYRING_HTTPS_OK: status, bearer store/rotate/remove, stale revision, binding, token echo, OAuth expiry, redirect-safe revoke')
    finally:
        if old_ca is None:os.environ.pop('SSL_CERT_FILE',None)
        else:os.environ['SSL_CERT_FILE']=old_ca
        engine.terminate();engine.wait(timeout=5)


def main():
    with tempfile.TemporaryDirectory(prefix='mcp-oauth-qa-') as name:
        temp=Path(name);s,ctx,cert=start_tls(temp)
        try:
            assert discover_mcp_oauth(s.origin+'/fallback',context=ctx)['endpoint']==s.origin+'/fallback'
            expect_error(lambda:discover_mcp_oauth(s.origin+'/wrong-resource',context=ctx),'does not match')
            expect_error(lambda:discover_mcp_oauth(s.origin+'/redirect-metadata',context=ctx),'redirected')
            expect_error(lambda:discover_mcp_oauth(s.origin+'/mcp'),'TLS')
            from unittest.mock import patch
            vectors=json.loads((ROOT/'tests/fixtures/mcp_oauth_policy.json').read_text())
            for row in vectors['addresses']:assert _mcp_ip_allowed(row['address'],row['local'])==row['allow'],row
            for row in vectors['urls']:
                local=urlsplit(row['resource']).hostname in ('127.0.0.1','localhost','::1')
                try:_mcp_destination(row['target'],local);passed=True
                except McpAuthError:passed=False
                assert passed==row['allow'],row
            with patch('native_rpc.socket.getaddrinfo',return_value=[(2,1,6,'',('8.8.8.8',443)),(2,1,6,'',('127.0.0.1',443))]):expect_error(lambda:_mcp_address('public.example',443,True),'private')
            for mode in ('issuer_scalar','issuer_mixed','issuer_duplicate','scope_scalar'):
                s.mode=mode;expect_error(lambda:discover_mcp_oauth(s.origin+'/mcp',context=ctx),'metadata array')
            for mode in ('query_scope','query_request','query_request_uri','query_encoded','query_empty','query_case'):
                s.mode=mode;resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);before=len(s.events);expect_error(lambda:discover_mcp_issuer(resource,s.issuer,context=ctx),'prefilled query');assert len(s.events)==before
            for mode in ('none_missing','none_scalar','none_mixed','pkce_scalar','response_scalar','grant_object'):
                s.mode=mode;resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);expect_error(lambda:discover_mcp_issuer(resource,s.issuer,context=ctx),'metadata array')
            s.mode='none_basic';resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);expect_error(lambda:discover_mcp_issuer(resource,s.issuer,context=ctx),'none authentication')
            s.mode='issuer_bool';resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);expect_error(lambda:discover_mcp_issuer(resource,s.issuer,context=ctx),'metadata boolean')
            s.mode='normal';resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);discovery=discover_mcp_issuer(resource,s.issuer,context=ctx)
            before=len(s.events);expect_error(lambda:McpOAuthAttempt({**discovery,'authorization_endpoint':s.origin+'/authorize?request_uri=x'},'', ['read'],context=ctx),'prefilled query');assert len(s.events)==before
            for mode in ('cimd_grant_scalar','cimd_redirect_scalar','cimd_redirect_mixed'):
                s.mode=mode;expect_error(lambda:McpOAuthAttempt(discovery,s.origin+'/client.json',['read'],context=ctx),'metadata array')
            s.mode='dcr_none_missing';expect_error(lambda:McpOAuthAttempt(discovery,'',['read'],context=ctx),'registration failed')
            print('MCP_OAUTH_HARDENING_OK: six query injection cases, explicit none, malformed/duplicate arrays, DCR/CIMD, private-address/DNS vectors, no registration before unsafe authorization')
            credential=oauth(s,ctx,wrong_state=True,wrong_path=True);assert credential['access_token']==ACCESS
            assert oauth(s,ctx,client='')['client_id']=='registered-accordcode-client'
            assert oauth(s,ctx,client=s.origin+'/client.json')['client_id']==s.origin+'/client.json'
            for mode,needle in [('wrong_audience','audience mismatch'),('mixed_audience','audience mismatch'),('jwt_audience','audience or issuer mismatch'),('expired','expiry'),('wrong_issuer','issuer'),('denial','denied')]:
                before=s.events.count('token');expect_error(lambda:oauth(s,ctx,mode=mode),needle)
                if mode in ('wrong_issuer','denial'):assert s.events.count('token')==before
            resource=discover_mcp_oauth(s.origin+'/mcp',context=ctx);discovery=discover_mcp_issuer(resource,s.issuer,context=ctx)
            attempt=McpOAuthAttempt(discovery,'fixture-public-client',['read'],context=ctx);cancel=threading.Event();cancel.set();before=s.events.count('token');expect_error(lambda:attempt.finish(cancel),'cancelled');assert s.events.count('token')==before
            attempt=McpOAuthAttempt(discovery,'fixture-public-client',['read'],context=ctx);expect_error(lambda:attempt.finish(timeout=.3),'expired');assert s.events.count('token')==before
            s.mode='slow_token';attempt=McpOAuthAttempt(discovery,'fixture-public-client',['read'],context=ctx);cancel=threading.Event();before=s.events.count('token')
            browser_thread=threading.Thread(target=browser,args=(attempt,ctx),daemon=True);browser_thread.start()
            def cancel_exchange():
                deadline=time.monotonic()+3
                while s.events.count('token')==before and time.monotonic()<deadline:time.sleep(.01)
                cancel.set()
            trigger=threading.Thread(target=cancel_exchange,daemon=True);trigger.start();expect_error(lambda:attempt.finish(cancel,timeout=5),'cancelled');trigger.join(3);browser_thread.join(3);assert s.events.count('token')==before+1
            s.mode='normal';print('MCP_OAUTH_CANCEL_EXCHANGE_OK: consent delivered, token POST in flight, cancellation returned no credential')
            print('MCP_OAUTH_HTTPS_OK: protected metadata header/well-known, PKCE+resource, registered/DCR/CIMD, TLS trust, wrong resource/audience/issuer, callback path/state, cancellation/expiry, consent denial')
            if '--native-engine' in sys.argv:actual_engine(s,ctx,cert,temp,credential)
        finally:s.shutdown();s.server_close()
if __name__=='__main__':main()
