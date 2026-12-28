#!/usr/bin/env python3
"""配布する実行ファイルに入っている部品の、ライセンス表示を1つのファイルにまとめる。  licenses.py > THIRD-PARTY.txt"""
import json, pathlib, subprocess, sys
T = 'x86_64-pc-windows-gnu'
meta = json.loads(subprocess.run(['cargo', 'metadata', '--format-version', '1', '--filter-platform', T], capture_output=True, check=True).stdout)
by = {p['id']: p for p in meta['packages']}; nodes = {n['id']: n for n in meta['resolve']['nodes']}
# 実行ファイルに入るものだけ。ビルドや試験にだけ使うものは除く
seen, todo = set(), [p['id'] for p in meta['packages'] if p['source'] is None]
while todo:
    i = todo.pop()
    if i in seen: continue
    seen.add(i)
    todo += [d['pkg'] for d in nodes[i]['deps'] if any(k['kind'] is None for k in d['dep_kinds'])]
texts, missing = {}, []
for i in sorted(seen, key=lambda i: by[i]['name']):
    p = by[i]
    if p['source'] is None: continue
    here = pathlib.Path(p['manifest_path']).parent
    names = lambda d: [f for f in sorted(d.iterdir()) if f.is_file() and any(f.name.upper().startswith(w) for w in ('LICENSE', 'LICENCE', 'COPYING', 'NOTICE', 'UNLICENSE', 'OFL'))]
    found = names(here)
    # 1つの置き場所に多くの部品があるときは、上の階層にある
    up = here
    while not found and up.parent != up and 'checkouts' in str(up.parent) and up.parent.name != 'checkouts':
        up = up.parent; found = names(up)
    # 同梱しているフォントなど
    found += [f for f in sorted(here.rglob('*')) if f.is_file() and f.parent != here and any(w in f.name.upper() for w in ('LICENSE', 'OFL', 'FONT_NOTICE')) and f.suffix.lower() in ('', '.txt', '.md')]
    found += [f for f in (here / 'THIRD_PARTY_NOTICES.md', up / 'THIRD_PARTY_NOTICES.md') if f.exists()]
    if p.get('license_file'): found.append(here / p['license_file'])
    label = f"{p['name']} {p['version']} ({p['license'] or 'see text'})"
    if not found: missing.append(label)
    for f in found:
        if f.exists(): texts.setdefault(f.read_text(errors='replace').strip(), []).append(label)
texts.setdefault(pathlib.Path('crates/ui/fonts/LICENSE-Inter.txt').read_text().strip(), []).append('Inter (OFL-1.1, reduced to the glyphs in use)')
print('Zanzo is MIT licensed (LICENSE.txt). It includes the work of the projects below.\n')
for t, who in sorted(texts.items(), key=lambda x: -len(x[1])):
    print('=' * 78 + '\n' + '\n'.join(dict.fromkeys(who)) + '\n' + '-' * 78 + '\n' + t + '\n')
if missing:
    print('=' * 78 + '\nNo license file is shipped with these. Their declared licenses are:\n' + '\n'.join(missing))
print(f'{len(seen)} 個、本文 {len(texts)} 種、本文なし {len(missing)}: {missing}', file=sys.stderr)
