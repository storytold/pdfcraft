//! Check baseline JPEG completeness before decoding.
//! Count complete entropy-coded blocks independently (ITU T.81 B.2, F.2).
//! Only one sequential Huffman scan is accepted; no coefficient buffers.
struct Bits<'a> {
    bytes: &'a [u8],
    current: u8,
    left: u8,
}

impl Bits<'_> {
    fn bit(&mut self) -> Option<u8> {
        if self.left == 0 {
            self.current = *self.bytes.split_off_first()?;
            if self.current == 255 && *self.bytes.split_off_first()? != 0 {
                return None;
            }
            self.left = 8;
        }
        self.left -= 1;
        Some((self.current >> self.left) & 1)
    }
    fn marker(&mut self, code: u8) -> Option<()> {
        let padding = (1u8 << self.left) - 1;
        if self.current & padding != padding || *self.bytes.split_off_first()? != 255 {
            return None;
        }
        self.left = 0;
        while self.bytes.first() == Some(&255) {
            self.bytes.split_off_first()?;
        }
        (*self.bytes.split_off_first()? == code).then_some(())
    }
    fn symbol(&mut self, table: &[u8]) -> Option<u8> {
        let (counts, symbols) = table.split_at_checked(16)?;
        let (mut code, mut base, mut index) = (0usize, 0usize, 0usize);
        for &count in counts {
            code = 2 * code + usize::from(self.bit()?);
            let end = base + usize::from(count);
            if code < end {
                return symbols.get(index + code.checked_sub(base)?).copied();
            }
            base = 2 * end;
            index += usize::from(count);
        }
        None
    }
    fn block(&mut self, dc: &[u8], ac: &[u8]) -> Option<()> {
        let size = self.symbol(dc)?;
        if size > 11 {
            return None;
        }
        for _ in 0..size {
            self.bit()?;
        }
        let mut i = 1usize;
        while i < 64 {
            let run = self.symbol(ac)?;
            if run == 0 {
                return Some(());
            }
            let size = run & 15;
            if size > 10 || (size == 0 && run != 0xf0) {
                return None;
            }
            i += 1 + usize::from(run >> 4);
            for _ in 0..size {
                self.bit()?;
            }
        }
        (i == 64).then_some(())
    }
}

pub(super) fn complete(raw: &[u8], w: usize, h: usize, n: usize) -> Option<()> {
    let mut rest = raw.strip_prefix(&[255, 216])?;
    let mut frame = None;
    let mut tables = [&[][..]; 8];
    let mut interval = 0;
    let scan = loop {
        rest = rest.strip_prefix(&[255])?;
        while rest.first() == Some(&255) {
            rest.split_off_first()?;
        }
        let marker = *rest.split_off_first()?;
        let size = u16::from_be_bytes(rest.get(..2)?.try_into().ok()?) as usize;
        let mut fields = rest.get(2..size)?;
        rest = &rest[size..];
        match marker {
            0xc0 if frame.is_none() && fields.len() == 6 + n * 3 && fields[0] == 8 && fields[5] as usize == n => frame = Some(&fields[6..]),
            0xc4 => {
                while !fields.is_empty() {
                    let id = *fields.split_off_first()?;
                    if id & 0xec != 0 {
                        return None;
                    }
                    let total: usize = fields.get(..16)?.iter().map(|&x| usize::from(x)).sum();
                    if total > 256 {
                        return None;
                    }
                    let (table, next) = fields.split_at_checked(16 + total)?;
                    tables[usize::from((id >> 4) * 4 + (id & 3))] = table;
                    fields = next;
                }
            }
            0xdd => interval = u16::from_be_bytes(fields.try_into().ok()?) as usize,
            0xdb | 0xe0..=0xef | 0xfe => (),
            0xda if fields.len() == 4 + n * 2 && fields[0] as usize == n && fields.ends_with(&[0, 63, 0]) => break &fields[1..1 + n * 2],
            _ => return None,
        }
    };
    let mut blocks = Vec::new();
    let (mut mx, mut my) = (1, 1);
    for (c, t) in frame?.as_chunks::<3>().0.iter().zip(scan.as_chunks::<2>().0) {
        let (x, y) = (usize::from(c[1] >> 4), usize::from(c[1] & 15));
        if c[0] != t[0] || !(1..=4).contains(&x) || !(1..=4).contains(&y) || t[1] & 0xcc != 0 {
            return None;
        }
        let pair = (tables[usize::from(t[1] >> 4)], tables[4 + usize::from(t[1] & 3)]);
        if n == 1 {
            blocks.push(pair);
        } else {
            mx = mx.max(x);
            my = my.max(y);
            blocks.extend(std::iter::repeat_n(pair, x * y));
        }
    }
    if blocks.len() > 10 {
        return None;
    }
    let mut bits = Bits { bytes: rest, current: 0, left: 0 };
    for mcu in 0..w.div_ceil(mx * 8) * h.div_ceil(my * 8) {
        if interval != 0 && mcu != 0 && mcu % interval == 0 {
            bits.marker(0xd0 + ((mcu / interval - 1) % 8) as u8)?;
        }
        for &(dc, ac) in &blocks {
            bits.block(dc, ac)?;
        }
    }
    bits.marker(0xd9)?;
    bits.bytes.is_empty().then_some(())
}
