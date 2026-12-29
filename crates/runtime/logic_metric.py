import re,os,subprocess,sys,collections
G='/Users/votiendat/WorkSpace/research_agent/docker-agent'
EX=['pkg/runtime/remote']
pk=['pkg/runtime','pkg/session','pkg/agent','pkg/team','pkg/compaction','pkg/toolapproval','pkg/tools/builtin/agent','pkg/sessiontitle','pkg/plans','pkg/modelpicker']
rs=''
for d in ['crates/runtime','crates/tools/src/builtin/agent']:
  for r,_,fs in os.walk(d):
    for f in fs:
      if f.endswith('.rs'): rs+=open(os.path.join(r,f)).read()
def snake(n):
  s=re.sub(r'([A-Z]+)([A-Z][a-z])',r'\1_\2',n); s=re.sub(r'([a-z0-9])([A-Z])',r'\1_\2',s); return s.lower()
NEG=re.compile(r'left out|deferred|not yet|unported|not ported|todo|missing|later wave|skipped|no port|out of scope',re.I)
rs_cite='\n'.join(l for l in rs.split('\n') if not NEG.search(l))
cited=set(re.findall(r'`(?:[A-Za-z_]+\.)?([A-Za-z_][A-Za-z0-9_]*)(?:\(\))?`',rs_cite))
fn=re.compile(r'^func\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)',re.M)
tot=mig=0; per=collections.OrderedDict()
for p in pk:
  for r,_,fs in os.walk(os.path.join(G,p)):
    for f in sorted(fs):
      if not f.endswith('.go') or f.endswith('_test.go'): continue
      path=os.path.join(r,f)
      if any(os.path.relpath(path,G).startswith(e) for e in EX): continue
      names=fn.findall(open(path).read())
      a=b=0; miss=[]
      for n in names:
        a+=1
        if n in cited or re.search(r'\b'+re.escape(snake(n))+r'\b',rs): b+=1
        else: miss.append(n)
      per[os.path.relpath(path,G)]=(b,a,miss); tot+=a; mig+=b
print(f'{mig}/{tot} = {100*mig/tot:.1f}%')
if len(sys.argv)>1:
  for k,(b,a,m) in sorted(per.items(),key=lambda x:-(x[1][1]-x[1][0])):
    if a-b>0: print(a-b,f'{b}/{a}',k,' '.join(m[:40]) if len(sys.argv)>2 else '')
