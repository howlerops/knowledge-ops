#!/usr/bin/env python3
"""List every object of an S3 bucket and search their bytes (spec 0078).

Stdlib only, AWS Signature V4, path-style. Usage:
  s3_scan.py list  --prefix P
  s3_scan.py scan  --prefix P NEEDLE [NEEDLE ...]
Endpoint, region, bucket and credentials come from S3_ENDPOINT, S3_REGION, S3_BUCKET,
S3_ACCESS_KEY, S3_SECRET_KEY. Exit 0 always on success of the scan; prints one line per
needle with the number of objects containing it. With --expect-absent exits 1 if any is found,
with --expect-present exits 1 if any is missing.
"""
import argparse, base64, datetime, hashlib, hmac, os, sys, urllib.parse, urllib.request
import urllib.error
import xml.etree.ElementTree as ET

EP = os.environ["S3_ENDPOINT"].rstrip("/")
REGION = os.environ["S3_REGION"]
BUCKET = os.environ["S3_BUCKET"]
AK = os.environ["S3_ACCESS_KEY"]
SK = os.environ["S3_SECRET_KEY"]
HOST = urllib.parse.urlparse(EP).netloc


def _sign(key, msg):
    return hmac.new(key, msg.encode(), hashlib.sha256).digest()


def request(path, query, method="GET", body=b"", extra=None, status=False):
    extra = extra or {}
    now = datetime.datetime.now(datetime.timezone.utc)
    amz, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
    canon_q = "&".join(
        f"{urllib.parse.quote(k, safe='')}={urllib.parse.quote(v, safe='')}"
        for k, v in sorted(query.items())
    )
    canon_path = urllib.parse.quote(path, safe="/")
    payload = hashlib.sha256(body).hexdigest()
    hdrs = {"host": HOST, "x-amz-content-sha256": payload, "x-amz-date": amz}
    hdrs.update({k.lower(): v for k, v in extra.items()})
    names = sorted(hdrs)
    headers = "".join(f"{n}:{hdrs[n]}\n" for n in names)
    signed = ";".join(names)
    canon = f"{method}\n{canon_path}\n{canon_q}\n{headers}\n{signed}\n{payload}"
    scope = f"{day}/{REGION}/s3/aws4_request"
    to_sign = f"AWS4-HMAC-SHA256\n{amz}\n{scope}\n{hashlib.sha256(canon.encode()).hexdigest()}"
    k = _sign(_sign(_sign(_sign(("AWS4" + SK).encode(), day), REGION), "s3"), "aws4_request")
    sig = hmac.new(k, to_sign.encode(), hashlib.sha256).hexdigest()
    auth = f"AWS4-HMAC-SHA256 Credential={AK}/{scope}, SignedHeaders={signed}, Signature={sig}"
    url = f"{EP}{canon_path}" + (f"?{canon_q}" if canon_q else "")
    send = {n: v for n, v in hdrs.items() if n != "host"}
    send["Authorization"] = auth
    req = urllib.request.Request(url, data=body or None, method=method, headers=send)
    # The endpoint is local: never go through the process proxy.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(req, timeout=60) as r:
            return (r.status, dict(r.headers), r.read()) if status else r.read()
    except urllib.error.HTTPError as e:
        if not status:
            raise
        return e.code, dict(e.headers), e.read()


def list_objects(prefix):
    out, token = [], None
    while True:
        q = {"list-type": "2", "prefix": prefix}
        if token:
            q["continuation-token"] = token
        root = ET.fromstring(request(f"/{BUCKET}", q))
        ns = {"s": root.tag.split("}")[0].strip("{")}
        for c in root.findall("s:Contents", ns):
            out.append((c.find("s:Key", ns).text, int(c.find("s:Size", ns).text)))
        if root.findtext("s:IsTruncated", namespaces=ns) == "true":
            token = root.findtext("s:NextContinuationToken", namespaces=ns)
        else:
            return out


def probe():
    """What the engine's conditional pointer write and delete_prefix need from the server."""
    key = f"/{BUCKET}/probe/pointer"
    ok = True

    def check(label, got, want):
        nonlocal ok
        good = got in want
        ok = ok and good
        print(f"  {'ok  ' if good else 'FAIL'} {label}: HTTP {got} (want {'/'.join(map(str, want))})")

    st, h, _ = request(key, {}, "PUT", b"one\n", {"If-None-Match": "*"}, True)
    check("PUT If-None-Match:* on a new key", st, (200,))
    etag = next((v for k, v in h.items() if k.lower() == "etag"), '"none"')
    st, _, _ = request(key, {}, "PUT", b"two\n", {"If-None-Match": "*"}, True)
    check("PUT If-None-Match:* on an existing key", st, (412,))
    st, _, _ = request(key, {}, "PUT", b"three\n", {"If-Match": '"deadbeef"'}, True)
    check("PUT If-Match with a stale ETag", st, (412,))
    st, h, _ = request(key, {}, "PUT", b"four\n", {"If-Match": etag}, True)
    check("PUT If-Match with the current ETag", st, (200,))
    st, _, b = request(key, {}, "GET", b"", None, True)
    check("GET after the conditional update", st if b == b"four\n" else -1, (200,))
    st, _, _ = request(f"/{BUCKET}/probe/absent", {}, "DELETE", b"", None, True)
    print(f"  info DELETE of an absent key: HTTP {st} (AWS S3 answers 204)")
    xml = b'<Delete><Object><Key>probe/absent</Key></Object></Delete>'
    md5 = base64.b64encode(hashlib.md5(xml).digest()).decode()
    st, _, b = request(f"/{BUCKET}", {"delete": ""}, "POST", xml, {"Content-MD5": md5}, True)
    text = b.decode(errors="replace")
    print(f"  info DeleteObjects with an absent key: HTTP {st}, {'<Error>' if '<Error>' in text else 'no <Error>'} "
          f"{'NoSuchKey' if 'NoSuchKey' in text else ''} (AWS S3 reports it under <Deleted>)")
    request(key, {}, "DELETE", b"", None, True)
    return 0 if ok else 1


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["list", "scan", "probe", "cat", "count"])
    ap.add_argument("--prefix", default="")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--expect-absent", action="store_true")
    ap.add_argument("--expect-present", action="store_true")
    ap.add_argument("needles", nargs="*")
    a = ap.parse_args()
    if a.cmd == "probe":
        return probe()
    if a.cmd == "cat":
        sys.stdout.write(request(f"/{BUCKET}/{a.prefix}", {}).decode())
        return 0
    objs = list_objects(a.prefix)
    if a.cmd == "count":
        print(len(objs))
        return 0
    total = sum(s for _, s in objs)
    print(f"bucket {BUCKET} prefix '{a.prefix}': {len(objs)} objects, {total} bytes")
    if a.cmd == "list":
        for k, s in (objs[: a.limit] if a.limit else objs):
            print(f"  {s:>10}  {k}")
        return 0
    needles = [n.encode() for n in a.needles]
    hits = {n: [] for n in needles}
    for key, _ in objs:
        body = request(f"/{BUCKET}/{key}", {})
        for n in needles:
            if n in body:
                hits[n].append(key)
    bad = False
    for n, keys in hits.items():
        print(f"  needle {n.decode()!r}: found in {len(keys)} of {len(objs)} objects")
        for k in keys[:5]:
            print(f"    {k}")
        if a.expect_absent and keys:
            bad = True
        if a.expect_present and not keys:
            bad = True
    return 1 if bad else 0


sys.exit(main())
