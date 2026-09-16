import re, sys
path = sys.argv[1]
lines = open(path, encoding='utf-8', errors='replace').read().split('\n')

# locate namespace blocks for SerialComs.Protocol
ns_start = None
blocks = []
cur = None
for i, l in enumerate(lines):
    m = re.match(r'^namespace (\S+)', l)
    if m:
        cur = (m.group(1), i)
        if m.group(1).endswith('SerialComs.Protocol'):
            blocks.append(i)
print('Protocol namespace block starts (0-based):', blocks)

start = blocks[0]
# find class decls
cls = []
for i in range(start, len(lines)):
    m = re.match(r'^\t(internal|public) (?:abstract |sealed )*(class|enum|interface) ([A-Za-z0-9_]+)', lines[i])
    if m:
        cls.append((i, m.group(3), m.group(2)))

for idx, (i, name, kind) in enumerate(cls):
    end = cls[idx+1][0] if idx+1 < len(cls) else len(lines)
    body = lines[i:end]
    if kind == 'enum':
        vals = [re.sub(r'\s*=\s*', ' = ', x.strip().rstrip(',')) for x in body if re.match(r'^\t\t[A-Za-z_]', x)]
        print(f'### ENUM {name}: ' + ' | '.join(vals))
        continue
    # find base(...) ctor args
    base_args = []
    for b in body:
        m = re.search(r':\s*base\((.*)\)\s*$', b)
        if m:
            base_args.append(m.group(1))
    print(f'### CLASS {name} (line {i+1}) base({"; base(".join(base_args) if base_args else ""})')
    # print PopulateSendData body
    for j, b in enumerate(body):
        if 'PopulateSendData' in b and 'override' in b:
            print('\n'.join(body[j:j+30]))
            break
