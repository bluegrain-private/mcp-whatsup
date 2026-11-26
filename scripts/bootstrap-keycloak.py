#!/usr/bin/env python3
"""Configure anonymous public-client DCR after realm import. Run on the host.
Admin credentials come from environment. No secrets are printed.
"""
import os,json,urllib.request,urllib.parse
base=os.environ['KEYCLOAK_ADMIN_URL'].rstrip('/')
def request(path,data=None,method=None,token=None,form=False):
    raw=urllib.parse.urlencode(data).encode() if form else json.dumps(data).encode() if data is not None else None
    headers={'Content-Type':'application/x-www-form-urlencoded' if form else 'application/json'}
    if token:headers['Authorization']='Bearer '+token
    with urllib.request.urlopen(urllib.request.Request(base+path,raw,headers,method=method),timeout=30) as r:
        body=r.read();return json.loads(body) if body else None
access=request('/realms/master/protocol/openid-connect/token',{'client_id':'admin-cli','grant_type':'password','username':os.environ['KC_BOOTSTRAP_ADMIN_USERNAME'],'password':os.environ['KC_BOOTSTRAP_ADMIN_PASSWORD']},form=True)['access_token']
path='/admin/realms/whatsup/components'
components=request(path,token=access)
for component in components:
    if component.get('providerType')!='org.keycloak.services.clientregistration.policy.ClientRegistrationPolicy':continue
    if component.get('subType')!='anonymous':continue
    if component['providerId']=='trusted-hosts':
        request(path+'/'+component['id'],method='DELETE',token=access)
        continue
    elif component['providerId']=='allowed-client-templates' or component['providerId']=='allowed-client-scopes':
        component['config']={'allowed-client-scopes':['openid','profile','email','wa:read','wa:send'],'allow-default-scopes':['true']}
    else:continue
    request(path+'/'+component['id'],component,method='PUT',token=access)
scopes=request('/admin/realms/whatsup/client-scopes',token=access)
read_scope=next(scope for scope in scopes if scope['name']=='wa:read')
mapper_path='/admin/realms/whatsup/client-scopes/'+read_scope['id']+'/protocol-mappers/models'
if not any(mapper.get('protocolMapper')=='oidc-sub-mapper' for mapper in request(mapper_path,token=access)):
    request(mapper_path,{'name':'whatsup-subject','protocol':'openid-connect','protocolMapper':'oidc-sub-mapper','config':{'access.token.claim':'true','id.token.claim':'true','introspection.token.claim':'true'}},method='POST',token=access)
profiles_path='/admin/realms/whatsup/client-policies/profiles'
profiles=request(profiles_path,token=access)
for profile in profiles.get('profiles',[]):
    if profile.get('name')!='whatsup-cimd':continue
    for executor in profile.get('executors',[]):
        if executor.get('executor') not in ['client-id-metadata-document','whatsup-compatible-cimd']:continue
        executor['executor']='whatsup-compatible-cimd'
        domains=executor.setdefault('configuration',{}).setdefault('cimd-allow-permitted-domains',[])
        if 'persistent.oaistatic.com' not in domains:domains.append('persistent.oaistatic.com')
request(profiles_path,{'profiles':profiles.get('profiles',[])},method='PUT',token=access)
print('DCR and CIMD policies configured. PKCE remains enforced by realm client policy.')
