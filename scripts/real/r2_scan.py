#!/usr/bin/env python3
"""Spec 0109: S3 helper for Cloudflare R2 (stdlib only, AWS Signature V4, path-style, over HTTPS).

Like s3_scan.py, but for a remote endpoint: HTTPS through the process proxy (the standard
HTTPS_PROXY variable) and the CA bundle of the environment (SSL_CERT_FILE or /root/.ccr/ca-bundle.crt);
TLS verification is never disabled. Endpoint, region, bucket and credentials come from S3_ENDPOINT,
S3_REGION, S3_BUCKET, S3_ACCESS_KEY, S3_SECRET_KEY. Nothing here prints them; every error line is
passed through `scrub`, which removes the endpoint host.

Commands:
  probe              conditional PUT on a new, existing, stale and current ETag, then a race
                     (RACE_N parallel writers; exactly one may win), then DeleteObjects on an absent key
  list|count|scan|cat   as in s3_scan.py (scoped to the bucket in S3_BUCKET; use --prefix)
  bucket-create | bucket-delete | bucket-check    for the one bucket in S3_BUCKET
  buckets-count      number of buckets in the account (names are not printed) and whether S3_BUCKET is among them
  purge              delete every object of S3_BUCKET under --prefix (never another bucket)
"""
import argparse, base64, concurrent.futures, datetime, hashlib, hmac, os, ssl, sys
import urllib.error, urllib.parse, urllib.request
import xml.etree.ElementTree as ET

EP = os.environ["S3_ENDPOINT"].rstrip("/")
REGION = os.environ.get("S3_REGION", "auto")
BUCKET = os.environ["S3_BUCKET"]
AK = os.environ["S3_ACCESS_KEY"]
SK = os.environ["S3_SECRET_KEY"]
HOST = urllib.parse.urlparse(EP).netloc
CA = os.environ.get("SSL_CERT_FILE") or "/root/.ccr/ca-bundle.crt"
CTX = ssl.create_default_context(cafile=CA)  # verification stays on
RACE_N = int(os.environ.get("RACE_N", "8"))


def scrub(text):
    return str(text).replace(HOST, "<account>").replace(HOST.split(".")[0], "<account>")


def _sign(key, msg):
    return hmac.new(key, msg.encode(), hashlib.sha256).digest()


def request(path, query, method="GET", body=b"", extra=None, status=False):
    extra = extra or {}
    now = datetime.datetime.now(datetime.timezone.utc)
    amz, day = now.strftime("%Y%m%dT%H%M%SZ"), now.strftime("%Y%m%d")
    canon_q = "&".join(
        f"{urllib.parse.quote(k, safe='')}={urllib.parse.quote(v, safe='')}" for k, v in sorted(query.items())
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
    req = urllib.request.Request(url, data=body if method in ("PUT", "POST") else None, method=method, headers=send)
    # urllib reads HTTPS_PROXY / NO_PROXY from the environment by itself.
    opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=CTX))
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


def etag_of(h):
    return next((v for k, v in h.items() if k.lower() == "etag"), '"none"')


def probe():
    key = f"/{BUCKET}/probe/pointer"
    ok = True

    def check(label, got, want, unit="HTTP"):
        nonlocal ok
        good = got in want
        ok = ok and good
        print(f"  {'ok  ' if good else 'FAIL'} {label}: {unit} {got} (want {'/'.join(map(str, want))})", flush=True)

    request(key, {}, "DELETE", b"", None, True)
    st, h, _ = request(key, {}, "PUT", b"one\n", {"If-None-Match": "*"}, True)
    check("PUT If-None-Match:* on a new key", st, (200,))
    etag = etag_of(h)
    st, _, _ = request(key, {}, "PUT", b"two\n", {"If-None-Match": "*"}, True)
    check("PUT If-None-Match:* on an existing key", st, (412,))
    st, _, _ = request(key, {}, "PUT", b"three\n", {"If-Match": '"deadbeef"'}, True)
    check("PUT If-Match with a stale ETag", st, (412,))
    st, h, _ = request(key, {}, "PUT", b"four\n", {"If-Match": etag}, True)
    check("PUT If-Match with the current ETag", st, (200,))
    st, _, b = request(key, {}, "GET", b"", None, True)
    check("GET after the conditional update", st if b == b"four\n" else -1, (200,))
    st, _, _ = request(key, {}, "PUT", b"five\n", {"If-Match": etag}, True)
    check("PUT If-Match with the ETag that was replaced (now stale)", st, (412,))
    # Races: RACE_N writers at once. A store that enforces the condition lets exactly one through.
    rk = f"/{BUCKET}/probe/race-new"
    request(rk, {}, "DELETE", b"", None, True)

    def put_new(i):
        return request(rk, {}, "PUT", f"w{i}\n".encode(), {"If-None-Match": "*"}, True)[0]

    with concurrent.futures.ThreadPoolExecutor(RACE_N) as ex:
        codes = sorted(ex.map(put_new, range(RACE_N)))
    wins = codes.count(200)
    check(f"{RACE_N} parallel PUT If-None-Match:* on one new key; codes={codes}", wins, (1,), "winners")
    st, h, _ = request(rk, {}, "GET", b"", None, True)
    cur = etag_of(h)

    def put_cas(i):
        return request(rk, {}, "PUT", f"c{i}\n".encode(), {"If-Match": cur}, True)[0]

    with concurrent.futures.ThreadPoolExecutor(RACE_N) as ex:
        codes = sorted(ex.map(put_cas, range(RACE_N)))
    wins = codes.count(200)
    check(f"{RACE_N} parallel PUT If-Match with the same current ETag; codes={codes}", wins, (1,), "winners")
    # Conditional delete is not needed by the engine; reported for completeness.
    st, _, _ = request(rk, {}, "DELETE", b"", {"If-Match": '"deadbeef"'}, True)
    print(f"  info DELETE with a stale If-Match: HTTP {st}")
    st, _, _ = request(f"/{BUCKET}/probe/absent", {}, "DELETE", b"", None, True)
    print(f"  info DELETE of an absent key: HTTP {st} (AWS S3 answers 204)")
    xml = b"<Delete><Object><Key>probe/absent</Key></Object></Delete>"
    md5 = base64.b64encode(hashlib.md5(xml).digest()).decode()
    st, _, b = request(f"/{BUCKET}", {"delete": ""}, "POST", xml, {"Content-MD5": md5}, True)
    text = b.decode(errors="replace")
    print(f"  info DeleteObjects with an absent key: HTTP {st}, {'<Error>' if '<Error>' in text else 'no <Error>'} "
          f"{'NoSuchKey' if 'NoSuchKey' in text else ''} (AWS S3 reports it under <Deleted>)")
    for k in (key, rk):
        request(k, {}, "DELETE", b"", None, True)
    return 0 if ok else 1


def delete_objects(keys):
    for i in range(0, len(keys), 500):
        chunk = keys[i : i + 500]
        xml = "<Delete><Quiet>true</Quiet>" + "".join(
            f"<Object><Key>{k.replace('&', '&amp;').replace('<', '&lt;')}</Key></Object>" for k in chunk
        ) + "</Delete>"
        b = xml.encode()
        md5 = base64.b64encode(hashlib.md5(b).digest()).decode()
        st, _, body = request(f"/{BUCKET}", {"delete": ""}, "POST", b, {"Content-MD5": md5}, True)
        if st != 200 or b"<Error>" in body and b"NoSuchKey" not in body:
            print(f"delete failed: HTTP {st} {scrub(body[:300].decode(errors='replace'))}")
            return 1
    return 0


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("cmd", choices=["list", "scan", "probe", "cat", "count", "bucket-create", "bucket-delete",
                                    "bucket-check", "buckets-count", "purge"])
    ap.add_argument("--prefix", default="")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--expect-absent", action="store_true")
    ap.add_argument("--expect-present", action="store_true")
    ap.add_argument("needles", nargs="*")
    a = ap.parse_args()
    if a.cmd == "probe":
        return probe()
    if a.cmd == "bucket-create":
        st, _, b = request(f"/{BUCKET}", {}, "PUT", b"", None, True)
        print(f"create bucket {BUCKET}: HTTP {st} {scrub(b[:200].decode(errors='replace')) if st >= 300 else ''}")
        return 0 if st == 200 else 1
    if a.cmd == "bucket-delete":
        st, _, b = request(f"/{BUCKET}", {}, "DELETE", b"", None, True)
        print(f"delete bucket {BUCKET}: HTTP {st} {scrub(b[:200].decode(errors='replace')) if st >= 300 else ''}")
        return 0 if st in (200, 204) else 1
    if a.cmd == "bucket-check":
        st, _, _ = request(f"/{BUCKET}", {"list-type": "2", "max-keys": "1"}, "GET", b"", None, True)
        print(f"bucket {BUCKET}: HTTP {st}")
        return 0 if st == 200 else 1
    if a.cmd == "buckets-count":
        root = ET.fromstring(request("/", {}))
        ns = {"s": root.tag.split("}")[0].strip("{")}
        names = [e.text for e in root.findall(".//s:Bucket/s:Name", ns)]
        print(f"account has {len(names)} bucket(s); {BUCKET} {'IS' if BUCKET in names else 'is NOT'} among them")
        return 0 if (BUCKET in names) == (not a.expect_absent) else 1
    if a.cmd == "purge":
        keys = [k for k, _ in list_objects(a.prefix)]
        rc = delete_objects(keys)
        left = len(list_objects(a.prefix))
        print(f"deleted {len(keys)} object(s) under '{a.prefix}' in {BUCKET}; {left} left")
        return rc or (1 if left else 0)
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


try:
    sys.exit(main())
except (urllib.error.URLError, OSError) as e:
    print(f"request failed: {scrub(e)}", file=sys.stderr)
    sys.exit(3)
