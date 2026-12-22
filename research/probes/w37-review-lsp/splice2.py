p='research/probes/w37-review-lsp/probe/src/extra.rs'
s=open(p).read()
s=s.rstrip()+chr(10)+open('research/probes/w37-review-lsp/diag_fn.rs.txt').read()
open(p,'w').write(s)
p2='research/probes/w37-review-lsp/probe/src/main.rs'
m=open(p2).read()
old='"deadlock" => extra::scenario_deadlock(),'
m=m.replace(old, old+chr(10)+'        "diaglookup" => extra::scenario_diaglookup(),', 1)
open(p2,'w').write(m)
print('diaglookup' in s, 'diaglookup' in m)
