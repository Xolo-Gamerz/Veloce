"""Build a deterministic fragmented AAC/MP4 stream from the committed tone fixture.

No FFmpeg or network dependencies. Only this known, small ISO BMFF fixture
is supported; this is a test generator, not a general MP4 parser.
"""
from struct import pack, unpack_from


def u32(*values):
    return pack(">" + "I" * len(values), *values)


def box(kind, payload):
    return u32(len(payload) + 8) + kind + payload


def full(kind, flags, payload):
    return box(kind, u32(flags) + payload)


def children(data):
    pos = 8
    while pos < len(data):
        size = unpack_from(">I", data, pos)[0]
        assert 8 <= size <= len(data) - pos
        yield data[pos:pos + size]
        pos += size
    assert pos == len(data)


def child(data, kind):
    return next(b for b in children(data) if b[4:8] == kind)


def zero_duration(data, offset):
    assert data[8] == 0  # version-zero headers in the fixture
    return data[:offset] + u32(0) + data[offset + 4:]


def fragmented_aac(source, fragment_count=24):
    top = dict((b[4:8], b) for b in children(b"\0" * 8 + source))
    moov = top[b"moov"]
    trak = child(moov, b"trak")
    mdia = child(trak, b"mdia")
    minf = child(mdia, b"minf")
    stbl = child(minf, b"stbl")
    stsz = child(stbl, b"stsz")
    default_size, sample_count = unpack_from(">II", stsz, 12)
    assert default_size == 0 and sample_count > 0
    sizes = unpack_from(">" + "I" * sample_count, stsz, 20)
    stco = child(stbl, b"stco")
    count, offset = unpack_from(">II", stco, 12)
    assert count == 1
    payload = source[offset:offset + sum(sizes)]
    assert len(payload) == sum(sizes)
    track_id = unpack_from(">I", child(trak, b"tkhd"), 20)[0]
    new_stbl = box(b"stbl", child(stbl, b"stsd")
                   + full(b"stts", 0, u32(0))
                   + full(b"stsc", 0, u32(0))
                   + full(b"stsz", 0, u32(0, 0))
                   + full(b"stco", 0, u32(0)))
    new_minf = box(b"minf", child(minf, b"smhd") + child(minf, b"dinf") + new_stbl)
    new_mdia = box(b"mdia", zero_duration(child(mdia, b"mdhd"), 24)
                   + child(mdia, b"hdlr") + new_minf)
    new_trak = box(b"trak", zero_duration(child(trak, b"tkhd"), 28) + new_mdia)
    mvex = box(b"mvex", full(b"trex", 0, u32(track_id, 1, 1024, 0, 0)))
    init = top[b"ftyp"] + box(b"moov", zero_duration(child(moov, b"mvhd"), 24)
                              + new_trak + mvex)
    # Each fragment contains a few repetitions of the original AAC packets.
    # The bytes and timing are deterministic; continuity is sufficient for
    # testing the real demuxer, decoder and producer backpressure.
    sizes = sizes * 8
    payload *= 8
    fragments = [init]
    for i in range(fragment_count):
        mfhd = full(b"mfhd", 0, u32(i + 1))
        tfhd = full(b"tfhd", 0x020000, u32(track_id))
        tfdt = full(b"tfdt", 0, u32(i * len(sizes) * 1024))

        def moof(data_offset):
            trun = full(b"trun", 0x201, u32(len(sizes), data_offset, *sizes))
            return box(b"moof", mfhd + box(b"traf", tfhd + tfdt + trun))

        fragments.extend((moof(len(moof(0)) + 8), box(b"mdat", payload)))
    return b"".join(fragments)
