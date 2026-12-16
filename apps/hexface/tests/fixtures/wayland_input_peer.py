#!/usr/bin/env python3
"""Module: hexface.tests.fixtures.wayland_input_peer
Purpose: Supply independent native input and clipboard behavior in an owned headless compositor.
Created: 2026-12-11
Architecture: Raw Python Wayland wire/FD code owns a second-output layer surface and virtual
input devices; requires the private fixture marker and never connects to a host session.
"""
import array,base64,json,os,socket,struct,sys,tempfile,time
from pathlib import Path
assert os.environ.get('HEXTK_WAYLAND_PRIVATE')=='1' and 'DISPLAY'not in os.environ
private_home=Path(os.environ['HOME']).resolve();root=Path(sys.argv[1]).resolve();assert private_home.name.startswith('hextk-private-wayland-') and root.is_relative_to(private_home/'runtime');root.mkdir(exist_ok=True)
stream=socket.socket(socket.AF_UNIX);stream.connect(os.environ['WAYLAND_DISPLAY']);stream.settimeout(.01)
W=lambda *v:struct.pack('='+len(v)*'I',*(x&0xffffffff for x in v))
def S(s):
    b=s.encode()+b'\0';return W(len(b))+b+b'\0'*((-len(b))%4)
def text(b,at=0):
    n=struct.unpack_from('=I',b,at)[0];return b[at+4:at+3+n].decode(),at+4+(n+3)//4*4
next_id=3;objects={1:'display',2:'registry'};pending=b'';fds=[];globals={};outputs={};bound={};serial=0;surface=0;layer=0;configured=False;key_serial=0;offers={};selection=0;sources={};reads=[];status={'events':[]};command='';files=[];pointer_ids={};keyboard=0
def new(kind):
    global next_id
    n=next_id;next_id+=1;objects[n]=kind;return n
def send(obj,op,body=b'',fd=None):
    packet=W(obj,((8+len(body))<<16)|op)+body
    if fd is None:stream.sendall(packet)
    else:
        n=stream.sendmsg([packet],[(socket.SOL_SOCKET,socket.SCM_RIGHTS,array.array('i',[fd]))]);stream.sendall(packet[n:])
def bind(interface,version):
    name,offered=next((n,v)for n,(i,v)in globals.items()if i==interface);id=new(interface);send(2,0,W(name)+S(interface)+W(min(version,offered),id));bound[interface]=id;return id
def snapshot():
    status.update(serial=serial,key_serial=key_serial,configured=configured,selection=selection,offers=offers)
    (root/'status.tmp').write_text(json.dumps(status));os.replace(root/'status.tmp',root/'status.json')
def handle(obj,op,b):
    global serial,key_serial,configured,selection
    kind=objects.get(obj);v=struct.unpack('='+len(b)//4*'I',b)
    if obj==1 and op==0:raise RuntimeError('compositor rejected independent peer: '+str(v)+' '+str(b))
    if obj==2 and op==0:
        name=v[0];interface,at=text(b,4);globals[name]=(interface,struct.unpack_from('=I',b,at)[0])
    elif kind=='callback':objects.pop(obj,None)
    elif kind=='wl_output' and op==4:outputs[text(b)[0]]=obj
    elif kind=='wl_seat' and op==0:
        if v[0]&1 and 'wl_pointer' not in bound:child=new('wl_pointer');bound['wl_pointer']=child;send(obj,0,W(child))
        if v[0]&2 and 'wl_keyboard' not in bound:child=new('wl_keyboard');bound['wl_keyboard']=child;send(obj,1,W(child))
    elif kind=='wl_keyboard':
        if op==0:os.close(fds.pop(0))
        elif op==3 and v[3]==1:key_serial=v[0]
    elif kind=='wl_pointer' and op==3 and v[3]==1:serial=v[0]
    elif kind=='layer' and op==0:
        send(obj,6,W(v[0]));width,height=v[1:3];pool=new('pool');buffer=new('buffer');f=tempfile.TemporaryFile();f.write(W(0xff2468aa)*(width*height));f.flush();files.append(f);send(bound['wl_shm'],0,W(pool,width*height*4),f.fileno());send(pool,0,W(buffer,0,width,height,width*4,0));send(pool,1);send(surface,1,W(buffer,0,0));send(surface,2,W(0,0,width,height));send(surface,6);configured=True
    elif kind=='wl_data_device':
        if op==0:objects[v[0]]='offer';offers[v[0]]=[]
        elif op==5:selection=v[0]
    elif kind=='offer' and op==0:offers[obj].append(text(b)[0])
    elif kind=='source' and op==1:
        mime,_=text(b);fd=fds.pop(0)
        try:os.write(fd,sources[obj][mime])
        finally:os.close(fd)
    elif kind=='source':
        if op in (2,3,4,5):
            status['events'].append({'source':obj,'event':{2:'cancelled',3:'drop_performed',4:'finished',5:'action'}[op],'action':v[0] if op==5 else None,'time_ns':time.monotonic_ns()})
            if op==5:status['drag_action']=v[0]
    snapshot()
def poll():
    global pending
    try:data,anc,_,_=stream.recvmsg(65536,socket.CMSG_SPACE(128))
    except socket.timeout:return
    if not data:raise RuntimeError('private compositor disconnected')
    for level,kind,value in anc:
        if level==socket.SOL_SOCKET and kind==socket.SCM_RIGHTS:
            a=array.array('i');a.frombytes(value[:len(value)//a.itemsize*a.itemsize]);fds.extend(a)
    pending+=data
    while len(pending)>=8:
        obj,h=struct.unpack_from('=II',pending);size=h>>16
        if len(pending)<size:break
        b=pending[8:size];pending=pending[size:];handle(obj,h&65535,b)
def roundtrip():
    callback=new('callback');send(1,0,W(callback));until=time.monotonic()+3
    while callback in objects:
        poll();assert time.monotonic()<until,'peer roundtrip timeout'
try:
    send(1,1,W(2));roundtrip()
    for interface,version in [('wl_compositor',4),('wl_shm',1),('zwlr_layer_shell_v1',4),('wl_seat',5),('wl_data_device_manager',3),('zwlr_virtual_pointer_manager_v1',2),('zwp_virtual_keyboard_manager_v1',1)]:bind(interface,version)
    for name,(interface,version)in list(globals.items()):
        if interface=='wl_output':id=new('wl_output');send(2,0,W(name)+S(interface)+W(min(4,version),id))
    roundtrip()
    for name,output in outputs.items():
        pointer=new('virtual_pointer');send(bound['zwlr_virtual_pointer_manager_v1'],2,W(bound['wl_seat'],output,pointer));pointer_ids[name]=pointer
    keyboard=new('virtual_keyboard');send(bound['zwp_virtual_keyboard_manager_v1'],0,W(bound['wl_seat'],keyboard))
    keymap=b'xkb_keymap { xkb_keycodes "test" { minimum=8; maximum=255; <TAB>=23; <ESC>=9; <AE01>=10; <AE02>=11; <RTRN>=36; <UP>=111; <DOWN>=116; <RIGHT>=114; <LEFT>=113; <HOME>=110; <END>=115; <COPY>=54; <CUT>=53; <PASTE>=55; }; xkb_types "test" { type "ONE_LEVEL" { modifiers=none; map[None]=Level1; }; }; xkb_compatibility "test" {}; xkb_symbols "test" { key <TAB> { type="ONE_LEVEL", [ Tab ] }; key <AE01> { type="ONE_LEVEL", [ 1 ] }; key <AE02> { type="ONE_LEVEL", [ 2 ] }; key <ESC> { type="ONE_LEVEL", [ Escape ] }; key <RTRN> { type="ONE_LEVEL", [ Return ] }; key <UP> { type="ONE_LEVEL", [ Up ] }; key <DOWN> { type="ONE_LEVEL", [ Down ] }; key <RIGHT> { type="ONE_LEVEL", [ Right ] }; key <LEFT> { type="ONE_LEVEL", [ Left ] }; key <HOME> { type="ONE_LEVEL", [ Home ] }; key <END> { type="ONE_LEVEL", [ End ] }; key <COPY> { type="ONE_LEVEL", [ c ] }; key <CUT> { type="ONE_LEVEL", [ x ] }; key <PASTE> { type="ONE_LEVEL", [ v ] }; }; };\0'
    keymap=keymap.replace(b"maximum=255;", b"maximum=255; <AB10>=61; <AC11>=48; <LCTL>=37; <LFSH>=50;")
    keymap=keymap.replace(b"key <AE01>", b'key <AB10> { type="ONE_LEVEL", [ slash ] }; key <LCTL> { type="ONE_LEVEL", [ Control_L ] }; key <LFSH> { type="ONE_LEVEL", [ Shift_L ] }; key <AC11> { type="ONE_LEVEL", [ eacute ] }; key <AE01>')
    # Physical letter keys for native setting searches. Preserve the existing
    # clipboard key definitions and the independent accented key.
    for first, row in [(16,"qwertyuiop"),(30,"asdfghjkl"),(44,"zxcvbnm")]:
        for number, symbol in enumerate(row, first):
            if symbol in "cxv": continue
            code=f"<K{number}>"
            keymap=keymap.replace(b"maximum=255;",f"maximum=255; {code}={number+8};".encode())
            keymap=keymap.replace(b"key <AE01>",f'key {code} {{ type="ONE_LEVEL", [ {symbol} ] }}; key <AE01>'.encode())
    for index, symbol in enumerate(("PowerOff","Sleep","Hibernate","Battery","MonBrightnessUp","MonBrightnessDown","KbdBrightnessUp","KbdBrightnessDown","KbdLightOnOff")):
        code=f"<P{index}>"
        keymap=keymap.replace(b"maximum=255;",f"maximum=255; {code}={180+index};".encode())
        keymap=keymap.replace(b"key <AE01>",f'key {code} {{ type="ONE_LEVEL", [ XF86{symbol} ] }}; key <AE01>'.encode())
    f=tempfile.TemporaryFile();f.write(keymap);f.flush();files.append(f);send(keyboard,0,W(1,len(keymap)),f.fileno());send(keyboard,2,W(0,0,0,0))
    device=new('wl_data_device');send(bound['wl_data_device_manager'],1,W(device,bound['wl_seat']))
    surface=new('surface');send(bound['wl_compositor'],0,W(surface));layer=new('layer');send(bound['zwlr_layer_shell_v1'],0,W(layer,surface,outputs['HEADLESS-2'],1)+S('independent-native-peer'));send(layer,0,W(0,0));send(layer,1,W(15));send(layer,2,W(0xffffffff));send(layer,4,W(2));send(surface,6);roundtrip()
    snapshot();print('ready',flush=True)
    while True:
        path=root/'command.json'
        if path.is_file():
            value=path.read_text()
            if value!=command:
                command=value;a=json.loads(command);op=a['op'];now=int(time.monotonic()*1000)&0xffffffff
                if op in ('press','release','move'):
                    pointer=pointer_ids[a.get('output','HEADLESS-1')];send(pointer,1,W(now,a.get('x',20),a.get('y',20),a.get('width',640),a.get('height',320)));send(pointer,4)
                    if op!='move':send(pointer,2,W(now,a.get('button',272),int(op=='press')));send(pointer,4)
                elif op=='retire-layer':
                    # Expose the second desktop after the peer's transfer checks.
                    send(layer,7);send(surface,0);roundtrip()
                elif op=='axis':
                    pointer=pointer_ids[a.get('output','HEADLESS-1')]
                    send(pointer,3,W(now,0,a['value']*256));send(pointer,4)
                elif op=='button':
                    pointer=pointer_ids[a.get('output','HEADLESS-2')];send(pointer,2,W(now,a.get('button',272),a['state']));send(pointer,4)
                elif op=='key':
                    mods=a.get('mods',0)
                    held=[code for mask,code in [(4,29),(1,42)] if mods&mask]
                    for code in held:send(keyboard,1,W(now,code,1))
                    send(keyboard,2,W(mods,0,0,0))
                    send(keyboard,1,W(now,a.get('key',1),1))
                    send(keyboard,1,W(now+1,a.get('key',1),0))
                    for code in reversed(held):send(keyboard,1,W(now+2,code,0))
                    send(keyboard,2,W(0,0,0,0))
                elif op=='receive':
                    assert selection and a['mime']in offers[selection];reader,writer=socket.socketpair();reader.setblocking(False);send(selection,1,S(a['mime']),writer.fileno());writer.close();reads.append((reader,bytearray(),a['mime'],a.get('sequence')))
                elif op=='selection':
                    assert serial;source=new('source');sources[source]={m:v.encode() for m,v in a.get('representations',{m:a.get('bytes','') for m in a.get('mimes',[])}).items()}
                    send(bound['wl_data_device_manager'],0,W(source))
                    for mime in sources[source]:send(source,0,S(mime))
                    send(device,1,W(source,serial))
                elif op=='drag':
                    assert serial;source=new('source');sources[source]={'text/uri-list':a['bytes'].encode()};send(bound['wl_data_device_manager'],0,W(source));send(source,0,S('text/uri-list'));send(source,2,W(a.get('actions',1)));send(device,0,W(source,surface,0,serial));status['drag_source']=source;status['drag_action']=0
                elif op=='quit':break
                status['command']=a.get('sequence');snapshot()
        poll()
        for reader,data,mime,sequence in reads[:]:
            try:
                b=reader.recv(8192)
                if b:data.extend(b);assert len(data)<=1024*1024
                else:reader.close();reads.remove((reader,data,mime,sequence));status.update(received=base64.b64encode(data).decode(),received_text=data.decode(),received_mime=mime,received_sequence=sequence);snapshot()
            except BlockingIOError:pass
finally:
    for fd in fds:os.close(fd)
    for reader,*_ in reads:reader.close()
    for f in files:f.close()
    stream.close()
