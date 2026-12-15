
import re
p='research/probes/w37-review-lsp/probe/src/extra.rs'
s=open(p).read()
def repl(s, start_marker, end_marker, new):
    i=s.index(start_marker)
    j=s.index(end_marker, i)
    return s[:i]+new+s[j:]
s=repl(s,'pub fn scenario_rename_race()','pub fn scenario_deadlock()',open('research/probes/w37-review-lsp/race_fn.rs.txt').read())
s=repl(s,'pub fn scenario_willrename_alias()','pub fn scenario_rename_race()',open('research/probes/w37-review-lsp/will_fn.rs.txt').read())
open(p,'w').write(s)
print('splice ok', 'renamerace2' in s, 'willalias2' in s)
