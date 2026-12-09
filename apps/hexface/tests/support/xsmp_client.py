# Module: hexface.tests.xsmp_client
# Purpose: Exercise the Rust server using independent installed X.Org libSM/libICE clients.
# Created: 2026-12-08
# Architecture: Test-only ctypes calls system libraries; production Hexface has no native bindings.
import ctypes as C
import json
import os
import pathlib
import select
import sys
import time

root = pathlib.Path(sys.argv[1])
previous = sys.argv[2].encode() if len(sys.argv) > 2 else None
sm = C.CDLL('libSM.so.6')
ice = C.CDLL('libICE.so.6')
P = C.c_void_p
Save = C.CFUNCTYPE(None, P, P, C.c_int, C.c_int, C.c_int, C.c_int)
Simple = C.CFUNCTYPE(None, P, P)
class Slot(C.Structure):
    _fields_ = [('callback', P), ('data', P)]
class Callbacks(C.Structure):
    _fields_ = [('save', Slot), ('die', Slot), ('complete', Slot), ('cancelled', Slot)]
class PropValue(C.Structure):
    _fields_ = [('length', C.c_int), ('value', P)]
class Property(C.Structure):
    _fields_ = [('name', C.c_char_p), ('kind', C.c_char_p), ('count', C.c_int), ('values', C.POINTER(PropValue))]
Prop = C.POINTER(Property)
Reply = C.CFUNCTYPE(None, P, P, C.c_int, C.POINTER(Prop))
sm.SmcOpenConnection.argtypes = [C.c_char_p, P, C.c_int, C.c_int, C.c_ulong, C.POINTER(Callbacks), C.c_char_p, C.POINTER(C.c_char_p), C.c_int, C.c_char_p]
sm.SmcOpenConnection.restype = P
sm.SmcGetIceConnection.argtypes = [P]; sm.SmcGetIceConnection.restype = P
sm.SmcSaveYourselfDone.argtypes = [P, C.c_int]
sm.SmcSetProperties.argtypes = [P, C.c_int, C.POINTER(Prop)]
sm.SmcDeleteProperties.argtypes = [P, C.c_int, C.POINTER(C.c_char_p)]
sm.SmcGetProperties.argtypes = [P, Reply, P]
sm.SmcRequestSaveYourself.argtypes = [P, C.c_int, C.c_int, C.c_int, C.c_int, C.c_int]
sm.SmcRequestSaveYourselfPhase2.argtypes = [P, Simple, P]
sm.SmcInteractRequest.argtypes = [P, C.c_int, Simple, P]
sm.SmcInteractDone.argtypes = [P, C.c_int]
sm.SmcCloseConnection.argtypes = [P, C.c_int, C.POINTER(C.c_char_p)]
ice.IceConnectionNumber.argtypes = [P]; ice.IceConnectionNumber.restype = C.c_int
ice.IceProcessMessages.argtypes = [P, P, P]; ice.IceProcessMessages.restype = C.c_int
ice.IceFlush.argtypes = [P]
sm.SmFreeProperty.argtypes = [Prop]
state = {'events': [], 'properties': {}, 'pid': os.getpid()}
options = {}
refs = []
def record(event):
    state['events'].append(event)
    print(event,file=sys.stderr,flush=True)
    temporary = root/'events.tmp'
    temporary.write_text(json.dumps(state)); temporary.replace(root/'events.json')
def set_properties(conn):
    properties = []
    for name, kind, values in [('Program','ARRAY8',[b'fixture-xsmp']),('RestartCommand','LISTofARRAY8',[b'/bin/echo', b'literal ; $()']),('RestartStyleHint','CARD8',[b'\x00']),('ProcessID','ARRAY8',[str(os.getpid()).encode()]),('_Vendor.Test','ARRAY8',[b'retained'])]:
        buffers = [C.create_string_buffer(v) for v in values]
        array = (PropValue*len(values))(*[PropValue(len(v), C.cast(buffer,P)) for v,buffer in zip(values,buffers)])
        prop = Property(name.encode(),kind.encode(),len(values),array)
        refs.extend(buffers+[array,prop]); properties.append(C.pointer(prop))
    array=(Prop*len(properties))(*properties); sm.SmcSetProperties(conn,len(properties),array)
def done(conn):
    state['needs_done']=False; sm.SmcSaveYourselfDone(conn,1)
@Simple
def phase_two(conn,data):
    record('phase-two')
    if not options.get('hold_phase_two',False): done(conn)
@Simple
def interact(conn,data):
    record('interact')
    if options.get('hold_interact',False): return
    sm.SmcInteractDone(conn,int(options.get('cancel',False)))
    if not options.get('cancel',False): sm.SmcRequestSaveYourselfPhase2(conn,phase_two,None)
@Save
def save(conn,data,kind,shutdown,interaction,fast):
    state['needs_done']=True
    record(f'save:{kind}:{shutdown}:{interaction}:{fast}')
    set_properties(conn)
    if options.get('hold_save',False): return
    if interaction: sm.SmcInteractRequest(conn,1 if interaction==2 else 0,interact,None)
    elif options.get('phase_two',False): sm.SmcRequestSaveYourselfPhase2(conn,phase_two,None)
    else: done(conn)
@Simple
def die(conn,data):
    record('die'); state['should_exit']=bool(options.get('exit_on_die',False))
@Simple
def complete(conn,data):
    record('complete'); sm.SmcGetProperties(conn,properties,None)
@Simple
def cancelled(conn,data):
    record('cancelled')
    if state.get('needs_done',False):done(conn)
@Reply
def properties(conn,data,count,props):
    result={}
    for index in range(count):
        prop=props[index].contents
        values=[C.string_at(prop.values[i].value,prop.values[i].length).hex() for i in range(prop.count)]
        result[prop.name.decode()]={'type':prop.kind.decode(),'values':values}
        sm.SmFreeProperty(props[index])
    state['properties']=result; record('properties')
callbacks=Callbacks(*[Slot(C.cast(callback,P),None) for callback in [save,die,complete,cancelled]])
client_id=C.c_char_p(); error=C.create_string_buffer(1024)
conn=sm.SmcOpenConnection(None,None,1,0,15,C.byref(callbacks),previous,C.byref(client_id),len(error),error)
if not conn:
    (root/'failure.json').write_text(json.dumps({'error':error.value.decode(errors='replace')})); sys.exit(2)
state['id']=client_id.value.decode(); record('registered')
ice_conn=sm.SmcGetIceConnection(conn); fd=ice.IceConnectionNumber(ice_conn)
sm.SmcGetProperties(conn,properties,None); ice.IceFlush(ice_conn)
while True:
    command=root/'command.json'
    if command.exists():
        requested=json.loads(command.read_text()); command.unlink()
        if requested['action'] in ['configure','interact','finish-interaction','phase-two','done']: options.update(requested)
        else: options=requested
        if options['action']=='close':sm.SmcCloseConnection(conn,0,None); record('closed');break
        if options['action']=='save':sm.SmcRequestSaveYourself(conn,2,int(options.get('shutdown',False)),options.get('interaction',0),0,int(options.get('global',False)))
        if options['action']=='configure': record('configured')
        if options['action']=='interact': sm.SmcInteractRequest(conn,options.get('dialog',1),interact,None)
        if options['action']=='finish-interaction': sm.SmcInteractDone(conn,int(options.get('cancel',False)))
        if options['action']=='phase-two': sm.SmcRequestSaveYourselfPhase2(conn,phase_two,None)
        if options['action']=='done': done(conn)
        if options['action']=='delete':
            names=(C.c_char_p*1)(b'_Vendor.Test');sm.SmcDeleteProperties(conn,1,names);sm.SmcGetProperties(conn,properties,None)
        ice.IceFlush(ice_conn)
    if select.select([fd],[],[],0.01)[0]:
        if ice.IceProcessMessages(ice_conn,None,None)!=0:record('transport-closed');break
        ice.IceFlush(ice_conn)
    if state.get('should_exit',False):
        sm.SmcCloseConnection(conn,0,None);record('closed');break
    if (root/'stop').exists():break
