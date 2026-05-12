import requests, time
t0 = time.time()
r = requests.post(
    "http://127.0.0.1:9191/solve",
    json={"sitekey":"0x4AAAAAADLyZ9ztTUV1Pm1F","url":"https://rpow2.com","action":"test"},
    timeout=90,
)
print(f"HTTP {r.status_code} in {time.time()-t0:.2f}s")
print(r.text[:300])
