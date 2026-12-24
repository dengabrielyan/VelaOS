#!/usr/bin/env python3
"""Exercise actual QMP button/key edges, power cycles and checkpoint recovery."""
from pathlib import Path
import json,os,re,socket,subprocess,tempfile,time
from contextlib import contextmanager
root=Path(__file__).resolve().parents[1]
art=root/'artifacts'
art.mkdir(exist_ok=True)
disk=root/'build/kernel-v3-gui.img'

def wait(fragment):
    for _ in range(500):
        s=log.read_text(errors='replace') if log.exists() else ''
        if fragment in s:return s
        if proc.poll() is not None or 'PANIC' in s:break
        time.sleep(.04)
    raise AssertionError(fragment+' missing\n'+s[-1100:])

def request(cmd,**args):
    channel.write(json.dumps(dict(execute=cmd,arguments=args)).encode()+b'\n')
    while True:
        resp=json.loads(channel.readline())
        if 'error' in resp:raise RuntimeError(resp)
        if 'return' in resp:return resp['return']

def move(x,y):
    events=[dict(type='abs',data=dict(axis=a,value=round(pos*32767/(extent-1))))
            for a,pos,extent in [('x',x,width),('y',y,height)]]
    request('input-send-event',events=events)
    time.sleep(.12)

def click(x,y,b='left'):
    move(x,y)
    for down in [True,False]:
        request('input-send-event',events=[dict(type='btn',data=dict(button=b,down=down))])
        time.sleep(.16)

def key(k):
    request('human-monitor-command',**{'command-line':'sendkey '+k+' 45'})
    time.sleep(.115)

def type_line(s):
    for k in s:key({' ':'spc','.':'dot'}.get(k,k))
    key('ret')
    time.sleep(.4)

def shot(name):
    time.sleep(.42)
    path=art/('tide-'+name+'.png')
    request('screendump',filename=str(path),format='png')

@contextmanager
def boot(n):
    global proc,channel,log,width,height
    log=art/f'workspace-{n}.log'
    log.unlink(missing_ok=True)
    monitor=str(tmp/f'control{n}')
    proc=subprocess.Popen([os.getenv('QEMU','qemu-system-x86_64'),'-machine','q35','-m','512M',
        '-bios',os.getenv('OVMF','/usr/share/ovmf/OVMF.fd'),
        '-drive',f'file={disk},if=ide,format=raw,snapshot=on','-net','none','-display','none','-no-reboot',
        '-serial',f'file:{log}','-device','virtio-tablet-pci',*home_args,
        '-qmp',f'unix:{monitor},server=on,wait=off'])
    try:
        out=wait('[gui] desktop ready')
        assert '[input] absolute tablet ready' in out and '[home] persistent=true' in out,out[-750:]
        width,height=map(int,re.search(r'desktop ready: (\d+)x(\d+)',out).groups())
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(8)
            sock.connect(monitor)
            with sock.makefile('rwb',buffering=0) as channel:
                assert 'QMP' in json.loads(channel.readline())
                request('qmp_capabilities')
                yield
                key('ctrl-q')
                wait('[gui] exit requested')
                assert proc.wait(timeout=8)==0
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=5)

with tempfile.TemporaryDirectory() as folder:
    tmp=Path(folder)
    home=tmp/'scratch.img'
    home_args=subprocess.check_output(['bash','-ec','source ../vm/home.sh; printf "%s\\0" "${RUSTOS_HOME_ARGS[@]}"'],
                                     cwd=root,env=dict(os.environ,RUSTOS_HOME_IMAGE=str(home))).decode().strip('\0').split('\0')
    with boot(1):
        wait('[home] persistent=true items=0')
        move(1100,805)
        shot('desktop')
        click(290,310,'right')
        shot('context')
        click(336,331)
        shot('create')
        type_line('projects')
        wait('[home] saved=true items=1')
        click(54,395,'right')
        click(115,451)
        type_line('archive')
        shot('renamed')
        assert log.read_text().count('[home] saved=true items=1')==2,log.read_text()[-550:]
    with boot(2):
        wait('restored generation 2')
        wait('[home] persistent=true items=1')
        click(54,395)
        wait('[wm] open Files')
        key('ctrl-shift-n')
        type_line('version 1')
        wait('[home] saved=true items=1')
        shot('files')
        click(54,41)
        type_line('native.exe')
        wait('native.exe exited with code 42')
        type_line('clock.exe')
        wait('clock.exe exited with code 0')
        key('ctrl-shift-esc')
        wait('[wm] open Tasks')
        move(1540,880)
        shot('manager')
        key('delete')
        wait('[wm] close Files')
        key('ret')
        wait('[wm] focus Terminal')
        shot('switch')
    assert b'archive' in home.read_bytes() and b'version 1' in home.read_bytes()
    # Corrupt only the newest checkpoint on our private disposable disk.
    with home.open('r+b') as f:
        f.seek(131*512)
        f.write(b'BROKEN!!')
    with boot(3):
        wait('restored generation 2')
        click(54,395,'right')
        click(110,485)
        shot('delete')
        click(width//2+120,(height-48)//2+61)
        wait('[home] saved=true items=0')
    with boot(4):
        wait('[home] persistent=true items=0')
        wait('restored generation 3')
        click(320,320,'right')
        click(368,377)
        type_line('note.txt')
        wait('[home] saved=true items=1')
        type_line('hello rustos')
        type_line('a second line')
        key('ctrl-z')
        key('ctrl-y')
        key('ctrl-s')
        shot('editor')
        key('ctrl-w')
        wait('[wm] close Editor')
    assert b'hello rustos\na second line\n' in home.read_bytes()
    with boot(5):
        wait('[home] persistent=true items=1')
        click(54,395)
        wait('[wm] open Editor')
        key('ctrl-end')
        type_line('after boot')
        key('ctrl-s')
        wait('[home] saved=true items=1')
        shot('reopened')
        key('ctrl-w')
        click(54,395,'right')
        click(108,520)
        click(340,310,'right')
        click(398,397)
        type_line('copy.txt')
        wait('[home] saved=true items=2')
        click(54,485)
        key('ctrl-end')
        key('ctrl-a')
        key('ctrl-c')
        key('ctrl-end')
        key('ctrl-v')
        key('ctrl-s')
        shot('copy')
        key('ctrl-w')
    assert b'copy.txt' in home.read_bytes()
    assert 2*b'hello rustos\na second line\nafter boot\n' in home.read_bytes()
    assert b'hello rustos\na second line\nafter boot\n' in home.read_bytes()
    print('PASS desktop, nested folders, rename, task controls, Win64, rollback, deletion and text editing across five boots')
