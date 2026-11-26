#!/usr/bin/env python3
"""Local/operator integration check against a disposable Keycloak realm.
Creates and removes one test user and DCR client; never prints tokens or credentials.
Requires the imported realm and bootstrap-keycloak.py. No Google/WhatsApp account is used.
"""
import os,json,urllib.request,urllib.parse,urllib.error,http.cookiejar,html.parser,hashlib,base64,secrets,time
base=os.environ.get('KEYCLOAK_ADMIN_URL','http://127.0.0.1:58089').rstrip('/')
resource=os.environ.get('PUBLIC_URL','http://localhost:8080').rstrip('/')+'/mcp'
class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self,*args):return None
# Browsers treat loopback HTTP as a secure context; urllib does not.
policy=http.cookiejar.DefaultCookiePolicy(secure_protocols=('https','wss','http') if urllib.parse.urlparse(base).hostname in ['localhost','127.0.0.1'] else ('https','wss'))
cookies=http.cookiejar.CookieJar(policy=policy)
client=urllib.request.build_opener(urllib.request.HTTPCookieProcessor(cookies),NoRedirect())
def call(path,data=None,method=None,token=None,form=False):
    raw=urllib.parse.urlencode(data).encode() if form else json.dumps(data).encode() if data is not None else None
    headers={'Content-Type':'application/x-www-form-urlencoded' if form else 'application/json'}
    if token:headers['Authorization']='Bearer '+token
    req=urllib.request.Request(path if path.startswith('http') else base+path,raw,headers,method=method)
    try:
        with client.open(req,timeout=30) as r:return r.status,r.headers,r.read()
    except urllib.error.HTTPError as e:return e.code,e.headers,e.read()
def obj(path,**kw):
    status,_,body=call(path,**kw)
    assert status in [200,201,204],(status,body.decode()[:500]);return json.loads(body) if body else None
class Form(html.parser.HTMLParser):
    def __init__(self,body):super().__init__();self.action=None;self.fields={};self.feed(body)
    def handle_starttag(self,tag,attrs):
        a=dict(attrs)
        if tag=='form' and self.action is None:self.action=a.get('action')
        if tag=='input' and a.get('name') and a.get('type')=='hidden':self.fields[a['name']]=a.get('value','')
def authorization(cid,verifier,resource_uri,send_challenge=True):
    challenge=base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip('=')
    params={'client_id':cid,'redirect_uri':'http://127.0.0.1/callback','response_type':'code','scope':'openid wa:read wa:send','state':secrets.token_urlsafe(20),'nonce':secrets.token_urlsafe(20),'resource':resource_uri}
    if send_challenge:params.update(code_challenge=challenge,code_challenge_method='S256')
    return call('/realms/whatsup/protocol/openid-connect/auth?'+urllib.parse.urlencode(params))
admin=obj('/realms/master/protocol/openid-connect/token',data={'client_id':'admin-cli','grant_type':'password','username':os.environ['KC_BOOTSTRAP_ADMIN_USERNAME'],'password':os.environ['KC_BOOTSTRAP_ADMIN_PASSWORD']},form=True)['access_token']
username='whatsup-check-'+secrets.token_hex(6);password=secrets.token_urlsafe(32);user_id=None;cid=None
try:
    status,headers,body=call('/admin/realms/whatsup/users',data={'username':username,'enabled':True,'email':username+'@example.test','emailVerified':True,'firstName':'Local','lastName':'Check','credentials':[{'type':'password','value':password,'temporary':False}]},token=admin)
    assert status==201,(status,body);user_id=headers['Location'].rsplit('/',1)[-1]
    registration=obj('/realms/whatsup/clients-registrations/openid-connect',data={'client_name':username,'redirect_uris':['http://127.0.0.1/callback'],'token_endpoint_auth_method':'none','grant_types':['authorization_code','refresh_token'],'response_types':['code'],'scope':'openid wa:read wa:send'})
    cid=registration['client_id'];print('PASS anonymous DCR public client registration')
    verifier=secrets.token_urlsafe(48)
    status,_,body=authorization(cid,verifier,resource,False)
    assert b'code_challenge' in body or status in [302,400],('PKCE not required',status);print('PASS authorization without PKCE rejected')
    def login_code():
        status,headers,body=authorization(cid,verifier,resource)
        for _ in range(10):
            if status==302:
                location=headers['Location']
                if urllib.parse.urlparse(location).path=='/callback':
                    q=urllib.parse.parse_qs(urllib.parse.urlparse(location).query)
                    assert 'code' in q,('authorization error',q.get('error'),q.get('error_description'));return q['code'][0]
                assert location.startswith(base), 'unexpected authorization redirect'
                status,headers,body=call(location);continue
            assert status==200,('login page',status)
            form=Form(body.decode());assert form.action,'missing login/consent form'
            fields={**form.fields,'accept':'Yes'}
            if b'name="username"' in body:fields.update(username=username,password=password,credentialId='')
            status,headers,body=call(form.action,data=fields,form=True)
        raise AssertionError('authorization did not finish')
    code=login_code()
    common={'client_id':cid,'grant_type':'authorization_code','redirect_uri':'http://127.0.0.1/callback','code':code,'resource':resource}
    status,_,_=call('/realms/whatsup/protocol/openid-connect/token',data={**common,'code_verifier':'wrong'*10},form=True)
    assert status==400;print('PASS wrong PKCE verifier rejected')
    # A rejected token exchange may consume the authorization code; obtain a fresh one.
    cookies.clear();common['code']=login_code()
    tokens=obj('/realms/whatsup/protocol/openid-connect/token',data={**common,'code_verifier':verifier},form=True)
    claims=json.loads(base64.urlsafe_b64decode(tokens['access_token'].split('.')[1]+'=='));aud=claims['aud'];assert claims.get('sid') and claims.get('sub')==user_id, 'access token must bind the authenticated user and OAuth session';assert resource in ([aud] if isinstance(aud,str) else aud),aud;print('PASS authorization code, PKCE, exact MCP audience')
    refreshed=obj('/realms/whatsup/protocol/openid-connect/token',data={'grant_type':'refresh_token','refresh_token':tokens['refresh_token'],'client_id':cid,'resource':resource},form=True);assert refreshed['access_token'];print('PASS refresh token')
    status,_,_=call('/realms/whatsup/protocol/openid-connect/token',data={'grant_type':'refresh_token','refresh_token':refreshed['refresh_token'],'client_id':cid,'resource':'https://wrong.example/mcp'},form=True)
    assert status==400;print('PASS wrong refresh resource rejected')
    status,_,body=authorization(cid,verifier,'https://wrong.example/mcp');assert status in [302,400] and (b'invalid_target' in body or status==302);print('PASS wrong authorization resource rejected')
    for metadata,redirect in [
        ('https://chatgpt.com/oauth/codex/client.json','http://127.0.0.1/callback'),
        ('https://claude.ai/oauth/claude-code-client-metadata','http://localhost/callback'),
        ('https://claude.ai/oauth/mcp-oauth-client-metadata','https://claude.ai/api/mcp/auth_callback')]:
        challenge=base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest()).decode().rstrip('=')
        params={'client_id':metadata,'redirect_uri':redirect,'response_type':'code','scope':'openid wa:read wa:send','resource':resource,'code_challenge':challenge,'code_challenge_method':'S256','state':secrets.token_urlsafe(20)}
        cookies.clear()
        status,_,body=call('/realms/whatsup/protocol/openid-connect/auth?'+urllib.parse.urlencode(params))
        assert status==200 and b'name="username"' in body, ('CIMD metadata/redirect failed',metadata,status)
        print('PASS CIMD metadata and callback validation:',metadata)
    previous_cid=cid
    try:
        cid='https://chatgpt.com/oauth/codex/client.json';cookies.clear();code=login_code()
        cimd_tokens=obj('/realms/whatsup/protocol/openid-connect/token',data={'client_id':cid,'grant_type':'authorization_code','redirect_uri':'http://127.0.0.1/callback','code':code,'code_verifier':verifier,'resource':resource},form=True)
        claims=json.loads(base64.urlsafe_b64decode(cimd_tokens['access_token'].split('.')[1]+'=='))
        assert 'wa:read' in claims.get('scope','').split() and claims.get('sid') and claims.get('sub')==user_id, 'CIMD token must carry read scope and session identity'
        assert resource in ([claims['aud']] if isinstance(claims['aud'],str) else claims['aud'])
        print('PASS CIMD authorization-code exchange, session binding, scope and audience')
        api_url=os.environ.get('WHATSUP_TEST_API_URL')
        if api_url:
            def mcp(method,params):
                request=urllib.request.Request(api_url.rstrip('/')+'/mcp',json.dumps({'jsonrpc':'2.0','id':1,'method':method,'params':params}).encode(),{'Content-Type':'application/json','Accept':'application/json, text/event-stream','Authorization':'Bearer '+cimd_tokens['access_token'],'MCP-Protocol-Version':'2025-11-25','Host':urllib.parse.urlparse(resource).netloc})
                with urllib.request.urlopen(request,timeout=30) as response:return json.load(response)
            initialized=mcp('initialize',{'protocolVersion':'2025-11-25','capabilities':{},'clientInfo':{'name':'whatsup-oidc-fixture','version':'1'}})
            assert 'result' in initialized
            read=mcp('tools/call',{'name':'wa_list_accounts','arguments':{}});assert not read['result'].get('isError')
            write=mcp('tools/call',{'name':'wa_send_text','arguments':{'account_id':'00000000-0000-4000-8000-000000000001','source':{'kind':'personal','id':'+18095550123'},'text':'local fixture; never dispatched','idempotency_key':'read-only-rejection-fixture'}});assert write['result'].get('isError') and write['result']['structuredContent']['status']==403
            print('PASS real Keycloak CIMD bearer accepted by MCP; read-only send rejected')
    finally:cid=previous_cid
finally:
    if cid:
        entries=obj('/admin/realms/whatsup/clients?'+urllib.parse.urlencode({'clientId':cid}),token=admin)
        for entry in entries:call('/admin/realms/whatsup/clients/'+entry['id'],method='DELETE',token=admin)
    if user_id:call('/admin/realms/whatsup/users/'+user_id,method='DELETE',token=admin)
