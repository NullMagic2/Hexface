#!/usr/bin/env python3
# Module: hexface.tools.wm_protocols
# Purpose: Generate and verify the explicit downloaded/native WM protocol inventory.
# Created: 2026-12-07
# Architecture: Parse the upstream supported list and application declarations, resolving imported
# constants from the pinned installed SDK and application sources without executing legacy code.
import argparse
import hashlib
import json
from pathlib import Path
import re
ROOT=Path(__file__).resolve().parent.parent
UPSTREAM=ROOT/'work/xfce-native/upstream/xfwm4-4.20.0/src/hints.c'
MANAGER=ROOT/'apps/hexface/src/desktop_wm/manager.rs'
SDK=Path('/usr/share/hextk/rust-vendor/hex-toolkit-0.5.0')
OUTPUT=ROOT/'reports/hexface-wm-protocol-inventory.json'

def inventory():
    source=UPSTREAM.read_text();start=source.index('atoms[i++] = display_info->atoms[NET_ACTIVE_WINDOW]');end=source.index('g_assert (i < ATOM_COUNT)',start)
    names=list(dict.fromkeys(re.findall(r'atoms\[i\+\+\] = display_info->atoms\[(\w+)\]',source[start:end])))
    paths=[MANAGER,ROOT/'apps/hexface/src/wm_session.rs',ROOT/'apps/hexface/src/wm_protocols.rs',ROOT/'apps/hexface/src/compositor.rs',ROOT/'apps/hexface/src/desktop_wm/manager/cycle.rs',ROOT/'apps/hexface/src/desktop_wm/manager/window_menu.rs',ROOT/'apps/hexface/src/workspaces.rs',ROOT/'src/desktop_panel/reservation.rs',ROOT/'apps/hexface/src/desktop_wm/manager/keyboard.rs',SDK/'src/desktop_snap.rs']
    constants={}
    for path in paths:
        for name,value in re.findall(r'const\s+(\w+):\s*&\[u8\]\s*=\s*b"([^"]+)"',path.read_text()):
            constants[name]=value
    native=MANAGER.read_text();start=native.index('let supported:');end=native.index('let mut ids',start)
    supported=[]
    for line in native[start:end].splitlines()[1:]:
        token=line.strip().removesuffix(',')
        if not token or token=='];':continue
        if token.startswith('b"'):value=token[2:-1]
        else:value=constants[token.rsplit('::',1)[-1]]
        supported.append(value)
    assert len(supported)==len(set(supported)), 'Duplicate advertised WM atoms'
    reasons={'NET_WM_SYNC_REQUEST':'Resize synchronization requires native SYNC availability','NET_WM_SYNC_REQUEST_COUNTER':'Resize synchronization requires native SYNC availability','NET_WM_PING':'Native ping deadlines and explicit Wait/Force Close choices are implemented','NET_WM_BYPASS_COMPOSITOR':'Separate compositor contracts W14/W15','NET_WM_OPAQUE_REGION':'Conservative full-scene compositor repaint does not require opaque-region hints','NET_WM_WINDOW_OPACITY':'Separate compositor contracts W14/W15','NET_WM_WINDOW_OPACITY_LOCKED':'Separate compositor contracts W14/W15','NET_STARTUP_ID':'Separate startup-notification contract','GTK_FRAME_EXTENTS':'GTK client-side shadow extents are not advertised','GTK_HIDE_TITLEBAR_WHEN_MAXIMIZED':'GTK-specific titlebar hint is not advertised','GTK_SHOW_WINDOW_MENU':'GTK menu client request is not advertised','NET_DESKTOP_LAYOUT':'Workspace service publishes layout; WM does not advertise the pager-owned hint'}
    metadata={'NET_WM_ICON','NET_WM_ICON_GEOMETRY','NET_WM_ICON_NAME','NET_WM_PID','NET_WM_CONTEXT_HELP'}
    atoms=[]
    for name in names:
        atom='_'+name;implemented=atom in supported
        atoms.append({'atom':atom,'upstream_identifier':name,'advertised':implemented,'handling':'Native root/client property or supported request/state handling' if implemented else ('Not advertised by WM; other desktop components may consume this metadata' if name in metadata else reasons.get(name,'Not advertised by the scoped native manager'))})
    return {'schema_version':1,'generator':'tools/hexface_wm_protocols.py','upstream_source':str(UPSTREAM.relative_to(ROOT)),'upstream_sha256':hashlib.sha256(UPSTREAM.read_bytes()).hexdigest(),'native_source':str(MANAGER.relative_to(ROOT)),'scope':'Explicit inventory of upstream advertised atoms and the native declaration. Unavailable protocols are not advertised. The inventory includes native Xinerama-order fullscreen monitor selection and the opt-in Rust Composite/Damage/Render compositor with native Present or explicit copy fallback. Window session checkpoints and identity restore, ping deadlines and generation-fenced resize-counter pacing are included. Sync hints are advertised only when native SYNC negotiation succeeds. GLX, unified output ICC, startup-notification metadata and full Xfwm parity are not claimed.','standards':['https://specifications.freedesktop.org/wm/latest/ar01s03.html','https://specifications.freedesktop.org/wm/latest/ar01s05.html','https://xorg.freedesktop.org/archive/X11R7.6/doc/xorg-docs/specs/ICCCM/icccm.html'],'atoms':atoms,'additional_native_atoms':sorted(set(supported)-{a['atom'] for a in atoms}),'conditional_advertisements':{'_NET_WM_SYNC_REQUEST':'Native SYNC extension negotiated','_NET_WM_SYNC_REQUEST_COUNTER':'Native SYNC extension negotiated'},'icccm_manager_selection_targets':['VERSION','TARGETS','TIMESTAMP'],'native_scope_notes':['Pointer and keyboard moveresize, modifier drags and cancellation share owned SDK drag leases and the legal-size controller.','Explicit ICCCM gravities 1 through 10, base/increment/aspect constraints and synthetic configure notifications are implemented; absent legacy gravity preserves native content origin. Advertised resize synchronization uses real counters, bounded pacing and ordinary fallback.','Selection replacement is cooperative relinquishment on selection loss; a second redirect owner is refused.']}

def main():
    parser=argparse.ArgumentParser();parser.add_argument('--check',action='store_true');args=parser.parse_args()
    value=inventory();encoded=json.dumps(value,ensure_ascii=False,indent=2)+'\n'
    if args.check:
        if OUTPUT.read_text()!=encoded:raise SystemExit('WM protocol inventory is stale; run tools/hexface_wm_protocols.py')
    else:OUTPUT.write_text(encoded)
    print(f"Validated {len(value['atoms'])} downloaded WM atoms and {len(value['additional_native_atoms'])} additional native atoms")
if __name__=='__main__':main()
