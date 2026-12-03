"""Exercise the normal CLI with a five-page asymmetric original fixture and render its pass PDFs."""

import json
import pathlib
import subprocess
import sys

cli = pathlib.Path(sys.argv[1]).resolve()
root = pathlib.Path(sys.argv[2]).resolve()
root.mkdir(exist_ok=True)
colors = [(1, 0, 0), (0, 1, 0), (0, 0, 1), (1, 0, 1), (0, 1, 1)]

objects = [b'<< /Type /Catalog /Pages 2 0 R >>', b'<< /Type /Pages /Count 5 /Kids [3 0 R 5 0 R 7 0 R 9 0 R 11 0 R] >>']
try:
    for index, rgb in enumerate(colors):
        content = f'{rgb[0]} {rgb[1]} {rgb[2]} rg {75 + index * 12} 510 140 70 re f\n'.encode()
        objects.extend([
            f'<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> /Contents {4 + index * 2} 0 R >>'.encode(),
            f'<< /Length {len(content)} >>\nstream\n'.encode() + content + b'endstream',
        ])
    pdf = bytearray(b'%PDF-1.7\n')
    offsets = []
    for index, value in enumerate(objects, 1):
        offsets.append(len(pdf))
        pdf += f'{index} 0 obj\n'.encode() + value + b'\nendobj\n'
    xref = len(pdf)
    pdf += f'xref\n0 {len(objects) + 1}\n0000000000 65535 f \n'.encode()
    for offset in offsets:
        pdf += f'{offset:010} 00000 n \n'.encode()
    pdf += f'trailer\n<< /Size {len(objects) + 1} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n'.encode()
    (root / 'source.pdf').write_bytes(pdf)
except OSError as error:
    raise SystemExit(f'could not write the synthetic PDF: {error}') from error

tools = json.loads(subprocess.check_output([str(cli), 'tools'], text=True, encoding='utf-8'))
schema = next(tool['input_schema'] for tool in tools if tool['name'] == 'doc_print')
fields = '''doc pages subset reverse layout scale per_sheet cols rows order border auto_rotate booklet_subset binding creep
overlap cut_marks marks marks_weight orientation comments_forms paper path printer copies collate duplex grayscale
manual_duplex reverse_backs area as_image dpi options color_management color_profile rendering_intent black_point_compensation'''
assert set(fields.split()) <= schema['properties'].keys()
assert schema['required'] == ['doc'] and schema['additionalProperties'] is False
assert schema['properties']['manual_duplex']['enum'] == ['front', 'back']
assert schema['properties']['reverse_backs']['type'] == 'boolean'
(root / 'doc-print-schema.json').write_text(json.dumps(schema, indent=2), encoding='utf-8')

marked = {'layout': 'fit', 'paper': 'Letter', 'marks': ['trim', 'registration'], 'marks_weight': 1.5}
outputs = [
    ('reference', marked),
    ('front', dict(marked, manual_duplex='front')),
    ('back', dict(marked, manual_duplex='back')),
    ('back-short-reversed', dict(marked, manual_duplex='back', duplex='short-edge', reverse_backs=True)),
    ('multiple-front', {'layout': 'multiple', 'per_sheet': 2, 'paper': 'Letter', 'manual_duplex': 'front'}),
    ('multiple-back', {'layout': 'multiple', 'per_sheet': 2, 'paper': 'Letter', 'manual_duplex': 'back', 'reverse_backs': True}),
]
script = [{'tool': 'doc_open', 'args': {'path': 'source.pdf'}}]
script += [{'tool': 'doc_print', 'args': dict(args, doc=1, path=f'{name}.pdf')} for name, args in outputs]
script_file = root / 'script.json'
script_file.write_text(json.dumps(script, indent=2), encoding='utf-8')
report = subprocess.check_output([str(cli), 'run', '--root', str(root), '--script', str(script_file), '--report'], text=True, encoding='utf-8')
(root / 'report.json').write_text(report, encoding='utf-8')
steps = json.loads(report)['steps']
for index, expected in [(2, ('front', 0, 3)), (3, ('back', 1, 3)), (4, ('back', 1, 3)), (5, ('front', 0, 2)), (6, ('back', 1, 2))]:
    out, = steps[index]['result']
    assert (out['manual_duplex']['pass'], out['manual_duplex']['blank'], out['sheets']) == expected, out


def images(name, count):
    prefix = root / name
    subprocess.run(['pdftoppm', '-r', '72', str(prefix.with_suffix('.pdf')), str(prefix)], check=True)
    images = []
    for path in sorted(root.glob(f'{name}-[0-9]*.ppm')):
        signature, geometry, max_value, data = path.read_bytes().split(b'\n', 3)
        assert signature == b'P6' and max_value == b'255'
        w, h = map(int, geometry.split())
        inks = {}
        marks = 0
        for i, chans in enumerate(zip(data[::3], data[1::3], data[2::3])):
            color = tuple(int(v > 200) for v in chans)
            if max(chans) < 70:
                marks += 1
            if color not in colors or any(60 <= v <= 200 for v in chans):
                continue
            x, y = i % w, i // w
            x0, y0, x1, y1 = inks.get(color, (x, y, x, y))
            inks[color] = (min(x0, x), min(y0, y), max(x1, x), max(y1, y))
        images.append(((w, h), inks, marks))
        path.unlink()
    assert len(images) == count, (name, images)
    return images


reference = images('reference', 5)
front = images('front', 3)
back = images('back', 3)
short = images('back-short-reversed', 3)
assert front == reference[::2]
assert back == [reference[1], reference[3], ((612, 792), {}, 0)]
assert short[0] == ((612, 792), {}, 0)
for (dims, inks, marks), (old_dims, old_inks, old_marks) in zip(short[1:], [reference[3], reference[1]]):
    assert dims == old_dims and inks.keys() == old_inks.keys()
    width, height = dims
    for color, (x0, y0, x1, y1) in old_inks.items():
        target = (width - 1 - x1, height - 1 - y1, width - 1 - x0, height - 1 - y0)
        assert all(abs(a - b) <= 2 for a, b in zip(inks[color], target)), (inks[color], target)
    assert min(marks, old_marks) > 20 and abs(marks - old_marks) <= old_marks * 0.15, (marks, old_marks)
assert all(marks > 20 for _, _, marks in front)

multiple_front = images('multiple-front', 2)
multiple_back = images('multiple-back', 2)
assert [set(ink) for _, ink, _ in multiple_front] == [set(colors[:2]), {colors[4]}]
assert [set(ink) for _, ink, _ in multiple_back] == [set(), set(colors[2:4])]
print('Marked fronts 1/3/5 and backs 2/4/blank retain the reference marks')
print('Short-edge reverse produces blank/4/2 with both marked pages rotated 180 degrees')
print('Two-up job splits imposed sides in sheet order and retains the blank back')
