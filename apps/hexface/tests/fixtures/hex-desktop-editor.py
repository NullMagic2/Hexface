#!/usr/bin/python3
import json,os,sys,time,pathlib,urllib.parse
root=pathlib.Path(__file__).parent
cfg=json.loads((root/'config.json').read_text())
with (root/'calls.jsonl').open('a') as f:f.write(json.dumps(sys.argv[1:])+'\n')
if '--help' in sys.argv:
 print('Editor help'+(' --print-saved-uri' if cfg.get('capable',True) else ''))
 sys.exit(0)
mode=cfg.get('mode','save')
if mode=='cancel':sys.exit(1)
if mode=='error':print('fixture refused',file=sys.stderr);sys.exit(2)
if mode=='oversize':print('x'*70000);sys.exit(0)
if mode=='sleep':
 (root/'started').write_text('started')
 time.sleep(60)
uri=sys.argv[-1]
path=pathlib.Path(urllib.parse.unquote(urllib.parse.urlsplit(uri).path))
create='--create-new' in sys.argv
if create:path=path/cfg.get('filename','saved.desktop')
else:(root/'original-copy').write_bytes(path.read_bytes())
if mode=='stale':pathlib.Path(cfg['original']).write_text('[Desktop Entry]\nType=Link\nName=Newer\nURL=https://new.example/\n')
if mode=='bad-uri':print('file:///outside.desktop');sys.exit(0)
path.write_text(cfg.get('document','[Desktop Entry]\nType=Link\nName=Saved\nURL=https://example.com/\n'))
if create:print(path.as_uri())
