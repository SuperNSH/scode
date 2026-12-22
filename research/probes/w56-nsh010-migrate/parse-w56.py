#!/usr/bin/env python3
import re,sys,glob,os
root=sys.argv[1] if len(sys.argv)>1 else os.path.expanduser("~/nsh/scode/research/probes/w56-nsh010-migrate/results")
for path in sorted(glob.glob(os.path.join(root,"*.log"))):
    text=open(path,encoding="utf-8",errors="replace").read()
    name=os.path.basename(path)
    before=re.search(r"uptime_before: .*load average: ([0-9.]+)",text)
    after=re.search(r"uptime_after: .*load average: ([0-9.]+)",text)
    for line in text.splitlines():
        if line.startswith("W41RESULT "):
            d=dict(re.findall(r"(\w+)=([^ \n]+)",line))
            print(f"{name}\tRESULT\tmode={d.get('mode')}\tpos={d.get('pos')}\tfixture={d.get('fixture')}\tedits={d.get('edits')}\tcpu={d.get('cpu_per_1000_s')}\tp50={d.get('p50_ms')}\tp95={d.get('p95_ms')}\tacc={d.get('acc_bytes_per_edit')}\titems={d.get('mount_items_per_edit')}\trss={d.get('rss_mb')}\tload={before.group(1) if before else '?'}->{after.group(1) if after else '?'}")
        elif line.startswith("W41SPECIAL "):
            d=dict(re.findall(r"(\w+)=([^ \n]+)",line))
            print(f"{name}\tSPECIAL\t{d.get('paste_1mib_ms','')}|{d.get('newline_ms','')}|{d.get('same_len_replace_ms','')}|{d.get('cursors1000_type_undo_ms','')}\tload={before.group(1) if before else '?'}->{after.group(1) if after else '?'}")
