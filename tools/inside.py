"""Prints what a saved recording holds, second by second and spike by spike.
Usage: python tools/inside.py <recording.json> [seconds] [spikes]"""
import json, sys

def trail(b):
    t = b['trail']; n = max(t['len_ms'], 0.001)
    keys = ('run_ms', 'starved_ms', 'gpu_ms', 'gpu_other_ms', 'disk_ms', 'paging_ms', 'pause_ms', 'other_ms', 'unknown_ms')
    return ' '.join('%s %.0f%%' % (k[:-3], 100 * t[k] / n) for k in keys if t[k] / n > 0.005)

def row(b):
    return 'len %.0f gpu %.1f (+%.1f) cpu %.1f top %.1f game %.0f others %.0f starved %.1f idle %.1f shader %.0f drv %.1f disk %.1f' % tuple(
        b[k] for k in ('len_ms', 'gpu_ms', 'gpu_other_ms', 'cpu_ms', 'top_thread_ms', 'game_cpu_ms', 'other_cpu_ms', 'starved_ms', 'idle_ms', 'shader_ms', 'driver_ms', 'disk_ms'))

def top(v, n=3):
    return ', '.join('%s %.1f' % (x['name'], x['ms']) for x in v[:n])

def show(label, b):
    print(label, row(b))
    print('        trail:', trail(b), '| threads:', top(b['trail'].get('threads', [])), '| code:', top(b['trail'].get('modules', []), 4), '| waited for:', top(b['trail'].get('others', [])))
    if b.get('modules'): print('        all main threads:', top(b['modules'], 6), '| wait:', ', '.join('%s %.1f %s by %s' % (t['name'], t['longest_wait_ms'], t['wait'], t.get('woken_by')) for t in b.get('threads', [])[:3]))
    print('        busy:', top(b.get('others', [])), '| card:', top(b.get('gpu_others', [])), '| drivers:', ', '.join('%s %.1f/%.1f' % (d['name'], d['total_ms'], d['max_ms']) for d in b.get('drivers', [])[:3]))

r = json.load(open(sys.argv[1], encoding='utf-8'))
a, s = (int(x) for x in (sys.argv[2:] + ['4', '6'][len(sys.argv) - 2:])[:2])
g = r['game']
print('=====', sys.argv[1], g['exe'], g.get('api'), 'frames', len(r['frames']), 'spikes', len(r['spikes']))
for x in r['timeline'][:a]:
    gpus = ' '.join('[%.0f%% %.0f MHz %.0f W]' % (c.get('load', 0), c['core_mhz'], c['power_w']) for c in x['gpus'])
    show('  %4.1f s' % x['t'], x['b']); print('        cards:', gpus)
for x in r['spikes'][:s]:
    show('  spike at %.2f s, %.1f ms (normal %.1f)' % (x['t'], x['ms'], x['normal_ms']), x['b'])
for x in r['normal'][:2]:
    show('  normal', x)
