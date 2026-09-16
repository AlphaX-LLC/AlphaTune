import re, sys
path = sys.argv[1]
filter_ns = sys.argv[2] if len(sys.argv) > 2 else None
src = open(path, encoding='utf-8', errors='replace').read().split('\n')
cur_ns = ''
for i, line in enumerate(src, 1):
    m = re.match(r'^namespace (\S+)', line)
    if m:
        cur_ns = m.group(1)
    m2 = re.match(r'^\t*(?:public|internal|private|protected)?\s*(?:sealed |abstract |static |partial |unsafe )*(class|struct|enum|interface|delegate) ([A-Za-z0-9_<>.,`\[\]]+)', line)
    if m2:
        if filter_ns and filter_ns not in cur_ns:
            continue
        print(f'{i}\t{cur_ns}\t{m2.group(1)} {m2.group(2)}')
