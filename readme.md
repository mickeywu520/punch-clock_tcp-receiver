# punch-clock_tcp-receiver

Rust 實作的 **SOYAL AR837EF 打卡機 TCP Receiver**。不透過官方 701Server，直接聆聽打卡機「Message Server」主動推播的 8031 TEXT 記錄，解析後以共用 JSON Protocol 送往 GCP。

## 文件對照（本倉庫四份 markdown 的唯一權威歸屬）

| 文件 | 角色 | 內容 | 唯一權威章節 |
|---|---|---|---|
| **readme.md（本文件）** | 入口／上手／**契約統整** | 建置、設定、機端設定、工具與實機驗證、**GCP JSON 契約**、**後台 REST API**、認證、冪等 | 全部（§7、§8 為統整重點） |
| `PRD.md` | 完整 PRD | 需求 FR-1~12、§2 設備與協定（8031 TEXT／83H/84H/2EH/87H／人員與卡片資料結構／實測）、附錄 A/B 事件碼、驗收標準 | PRD §1–4、§6–8、附錄 |
| `PRD_punch_class_integration.md` | 接收端↔後台課堂出席轉拋契約 | 轉拋原則、欄位對照（後台用途）、可靠性契約、後台驗收情境 | 整合 PRD §1–9 |
| `backend_punch_api.md` | 後台 REST API 索引 | 三個端點清單與權威章節位置 | 見 readme §7、§8 |

> **統整原則（2026-09-27）**：凡跨文件重複之內容（GcpPunchEvent 欄位定義／範例、`POST /api/v1/punch-events` 格式、回應 per-item status、冪等與重試、認證設定、校時警告）一律以 **readme §7、§8** 為唯一權威版本；另三份文件已同步瘦身、改為指向本文件，避免多版本漂移。協定細部（封包格式、事件碼表）仍以 `PRD.md` 為準。

## 1. 架構

```
AR837EF ──TCP 8031 (TEXT, 主動連出)──▶ receiver ──HTTPS JSON──▶ GCP (Cloud Run / API GW / Pub/Sub)
```

## 2. 需求

- Rust 1.70+（`cargo --version`）

## 3. Build & Run

```bash
cargo build --release

# 以 config.json 啟動（未提供則用預設值 + 環境變數）
.\target\release\punch-clock-tcp-receiver.exe config.json
# 或無參數（使用預設 0.0.0.0:8031）
.\target\release\punch-clock-tcp-receiver.exe
```

複製設定檔：

```bash
Copy-Item config.example.json config.json   # PowerShell
```

### 3.1 設定（唯一權威：config 結構見 `PRD.md` §6）

| 參數 | 環境變數 | 預設 | 說明 |
|---|---|---|---|
| `listen.bind` | `PUNCH_BIND` | `0.0.0.0` | 監聽位址 |
| `listen.port` | `PUNCH_PORT` | `8031` | 監聽埠（TEXT 模式） |
| `listen.mode` | - | `text` | 目前僅支援 `text` |
| `ui.enabled` | `PUNCH_UI_ENABLED` | `true` | `0`＝關閉 UI，等同 `--headless` |
| `punch_clock.ip` / `command_port` | - | - | 卡鐘指令埠（校時／寫入人員用，實測 `192.168.1.127:1621`） |
| `device.classroom` | - | 無 | 教室名稱（GUI「設定 → 教室名稱」可改；未設定時 API 送 `null`） |
| `gcp.endpoint_url` | `PUNCH_GCP_URL` | 無 | GCP 收件 URL（POST JSON，後台為 `/api/v1/punch-events`） |
| `gcp.bearer_token` | `PUNCH_GCP_TOKEN` | 無 | `Authorization: Bearer` |
| `gcp.api_key_value` | `PUNCH_GCP_API_KEY` | 無 | header 驗證（後台 `PUNCH_API_KEY`） |
| `gcp.api_key_header` | `PUNCH_GCP_API_KEY_HEADER` | `X-Api-Key` | header 名稱 |
| `hr.endpoint_url` | `PUNCH_HR_URL` | 無 | 人資後台收件 URL（同一批事件，第二個目的地） |
| `hr.bearer_token` | `PUNCH_HR_TOKEN` | 無 | `Authorization: Bearer` |
| `hr.api_key_value` | `PUNCH_HR_API_KEY` | 無 | header 驗證（人資後台 `PUNCH_API_KEY`） |
| `hr.api_key_header` | `PUNCH_HR_API_KEY_HEADER` | `X-Api-Key` | header 名稱 |
| `receiver_id` | `PUNCH_RECEIVER_ID` | `punch-clock-01` | 實例識別 |
| `spool_dir` | - | `./spool` | 送達失敗暫存目錄（JSONL） |

> Token／API Key 之值勿進 git（`.env`／Secret Manager）。認證細節與 401 行為見 §7.3。

## 4. 打卡機（機端）設定

瀏覽器進入控制器 Web（`Network Setting`）：

- `Message Server IP 1st` = receiver 的 IP
- `Message Port 1st` = `8031`（單向 TEXT，不需 ACK）
- `Message Server IP 2nd` = （選填）備援
- 儲存後，每次刷卡即自動推送一筆記錄。

> **現場流程**：施工人員以 receiver 的 **iced UI** 查閱本機 IPv4（啟動時自動列舉，**只顯示與卡鐘同網段的位址**，WSL／Hyper-V 虛擬網卡會排除；大字顯示 `IP : 8031`），填入後台 `Message Server IP 1st`、`Message Port 1st`＝`8031` 儲存即可。後台預設 `0.0.0.0`／`0`＝推播關閉。
>
> ⚠️ **實測更正（AR-821EFv5／4V6）**：8031 文字推播僅在**重開機／開機**時出現，刷卡當下不會推送。即時打卡改以 **25H/37H 主動拉取**補足（見 `PRD.md` §2.9）；寫入／讀取人員走另一支 TCP 指令埠（實測 `1621`），不需 8033 雙向 hosting。
>
> ⚠️ **機端 RTC 不可信**：實測本機時間為 `2010-11-09`（未校時）。`occurred_at` 正確性取決於校時（網路頁或 `23H`）；未校時則課堂對應／遲到判定全錯（§7.2 `occurred_at`、§8）。

## 5. 驗證（不接真實打卡機）

**1) 起一個假的 GCP 收件端**（另開視窗）：

```bash
python -m http.server 9000
# 或用 mock_gcp.py (Tools/python simple POST echo)
```

**2) 啟動 receiver**（指向假 GCP）：

```bash
$env:PUNCH_GCP_URL="http://127.0.0.1:9000/api/punch-events"
.\target\release\punch-clock-tcp-receiver.exe
```

**3) 模擬打卡機推記錄**：

```bash
python tools/mock_sender.py --host 127.0.0.1 --port 8031 --count 3 --interval 1
```

**4) 執行單元測試**：

```bash
cargo test
```

測試含官方範例行：`21'05/12 13:38:54 [001.17:0B](0)00000000D4B81403 rSammi (M11)Normal Access`。

## 6. 與真實打卡機連線測試（`tools/`）

`tools/` 內有四支 Python 工具（僅用標準庫）：

| 工具 | 用途 |
|---|---|
| `soyal_proto.py` | SOYAL 標準封包組裝/解析（0x7E 短封包、FF 00 5A A5 長封包、XOR/SUM、TCP 串流切包） |
| `punch_admin.py` | CLI：通訊測試、新增／讀取／刪除人員與卡片、讀取事件記錄 |
| `mock_device.py` | 假打卡機（含 8FH 人臉模板；沒有實機時可離線驗證整條路徑） |
| `raw_probe.py` | 原始位元組探測（釐清某個 Port 到底吃哪種格式） |

另有 Rust 測試工具 `src/bin/face_copy.rs` → `face_copy.exe`（人臉讀寫驗證，免 Python）：

```bash
cargo build --release --bin face_copy
```

`face_copy.exe` 常用指令（2026-12-10 新增 `diag` / `import-faces`）：

```bash
face_copy.exe diag --host 192.168.1.127 --from 1 --to 27 [--gap-ms 500]
#   同一條連線逐位址探測 0x33，輸出 face_diag.txt（有臉/無臉、毫秒、換新連線重測）

face_copy.exe import-faces --host 192.168.1.127 --in people.json [--yes] [--gap-ms 500]
#   吃雲端 /roster JSON（{version, people:[…]}），用卡號對卡鐘位址，只寫人臉
```

> 兩支 exe 都會把主控台設成 UTF-8，中文不再亂碼。

### 1) 離線自我測試（不需連線）

```bash
python tools/punch_admin.py selftest     # 38 項：datasheet 範例 + 實機擷取向量
```

### 2) 沒有實機時，先跑假打卡機

```bash
python tools/mock_device.py --port 1621                        # 視窗 A
python tools/punch_admin.py info --host 127.0.0.1 --port 1621  # 視窗 B
```

### 3) 對真實打卡機（實測 192.168.1.127:1621）

```bash
python tools/punch_admin.py probe --host 192.168.1.127 --ports 1621,1601,80
python tools/punch_admin.py info  --host 192.168.1.127 --port 1621       # 24H 時間/版本 + 18H
python tools/punch_admin.py dump-log --host 192.168.1.127 --port 1621    # 25H 讀事件記錄
python tools/punch_admin.py scan-users --host 192.168.1.127 --port 1621 --start 1 --end 30

# 寫入類預設 dry-run（只印封包），一定要加 --yes 才會真的寫入
python tools/punch_admin.py add-user --host 192.168.1.127 --port 1621 \
    --addr 1000 --uid 00000000D4B81403 --yes
# --uid 也可直接吃 site:card 十進位（Site Code : Card Code，PRD §2.6）：
python tools/punch_admin.py add-user --host 192.168.1.127 --port 1621 --addr 1 --uid 64867:29942 --yes
python tools/punch_admin.py verify   --host 192.168.1.127 --port 1621 \
    --addr 1 --expect-uid 64867:29942
python tools/punch_admin.py del-user --host 192.168.1.127 --port 1621 \
    --start 1000 --end 1000 --yes
```

### 4) 實機驗證結果（2026-09-19；AR-821EFv5、韌體 4V6、Node ID 1、TCP Port 1621）

| 項目 | 送出的封包 | 實機回覆 | 結果 |
|---|---|---|---|
| 18H 輪詢 | `7E 04 01 18 E6 FF` | `7E 0A 00 09 01 00 01 00 10 40 A6 01` | ✅ 可用 |
| 24H 讀時間/版本 | `7E 04 01 24 DA FF` | `7E 24 00 03 01 1A 0C 00 03 09 0B 0A 46 …` | ✅ 韌體 4V6；**機端 RTC 未校時（2010-11-09）** |
| 25H 讀事件記錄 | `7E 04 01 25 DB 01` | `7E 21 00 18 01 32 22 0E …` | ✅ 可讀（echo code 為 `0x18`，非文件寫的 `0x03`） |
| 84H 新增人員+卡片 | `7E 1F 01 84 01 …` | `7E 0F 00 04 01 C3 46 0F 91 10 10 00 …` | ✅ ACK |
| 87H 回讀人員 | `7E 07 01 87 03 E8 01 93 07` | `7E 1D 00 03 01 00 00 00 00 8E A1 4A FE …` | ✅ 與寫入內容一致 |
| 85H 刪除人員 | `7E 08 01 85 03 E8 03 E8 7B D7` | `7E 0F 00 04 01 C3 46 …` | ✅ ACK，回讀變空白 |

詳細逐封包紀錄與掃描／整表清除／Free Access 實測見 `PRD.md` §2.7、§2.9。

### 5) GUI 人員管理：重複新增防呆（2026-12-04）

「人員管理 → 新增人員」送出前會先回讀卡鐘人員（87H，姓名取 2EH），再比對：

| 情況 | 行為 |
|---|---|
| 卡號 UID 已存在 | **阻擋**，顯示「位址 N（姓名），請先刪除或改用其他卡號」 |
| 姓名已存在、卡號不同 | **提醒**，再按一次「新增」才寫入（同名可能是不同人） |
| 指定地址已被占用 | 沿用 84H 同位址覆寫 |

- 卡號 UID 比對不分大小寫；姓名比對會去頭尾空白。
- 姓名比對依賴 2EH 回讀；讀不到姓名時只擋卡號。
- 回讀會先以 `12H/15H` 取得已註冊人數，讀滿即停（位址上限 16383，對應容量模式 16384）；讀不到人數時退回 2048。
- 新增時未指定位址會從 `1` 起找第一個空位，掃描上限 `0x3FFF`（16383）；卡鐘額定容量 16000 人。
- CSV 批次匯入會先對卡鐘與檔內卡號去重，略過的列記在「寫入紀錄」。

### 6) GUI 人員管理：更新與刪除（2026-12-04）

- 「重新整理清單」以 87H 回讀人員（姓名取 2EH）。每列可直接按「刪除」（兩段確認），或按「載入」帶入表單更新。
- **更新**：84H 同位址覆寫，以 87H 原記錄為底，保留 PIN／到期日／群組／等級；2EH 更新姓名。
- **刪除**：二次確認 → 85H 刪人員 → **2EH 清姓名（16 bytes `0x00`）** → 8FH `0x32` 清人臉。
  姓名／人臉未註冊時 NACK 視為正常，人員已刪除即成功。
  （2026-12-10 補上 2EH：實機 85H 不會清 alias，空位址會留下舊名字，後台顯示 `Invalid` 但有名字。）
- 更新時若清空姓名，卡鐘上的舊姓名不會被清除（2EH 不接受空字串）。
- 刪除後位址可重用；人臉已一併清除，新人員不會繼承舊人臉。
- **實機測試（2026-12-04）**：新增、更新、刪除（含人臉清除）已於補習班電腦遠端測試通過。

### 7) 人臉同步模擬器（無實機）

`mock_device.py` 已支援 8FH `0x31`～`0x34`，人臉存在記憶體；可用兩個實例模擬 A/B 兩台卡鐘：

```powershell
# A、B 兩台模擬器
python tools/mock_device.py --port 1621
python tools/mock_device.py --port 1622

# 產生一張 784-byte 測試模板並寫到 A 的位址 5
python -c "open('face.bin','wb').write(bytes(range(256))*3 + bytes(16))"
target\release\face_copy.exe write --host 127.0.0.1 --port 1621 --addr 5 --in face.bin --yes

# A 讀 → B 寫 → B 讀回比對
target\release\face_copy.exe roundtrip --src-host 127.0.0.1 --src-port 1621 --src-addr 5 `
    --dst-host 127.0.0.1 --dst-port 1622 --dst-addr 6 --yes
```

- 可驗證：封包格式、200-byte 分片、500ms 間隔、ACK、先刪再寫、讀回一致、跨實例複製。
- 不可驗證：真實感測器與辨識、模板是否綁機器、韌體差異；這些仍要實機確認。
- 模擬器資料只在記憶體，重啟即清空。

### 8) 雲端人員／人臉同步（clock-cloud-service）

設定頁新增「卡鐘雲端服務」：

| 欄位 | 範例 |
|---|---|
| Endpoint | `https://api.hsedu.com.tw/clock` |
| API Key | 與服務 `.env` 的 `PUNCH_SYNC_API_KEY` 相同 |
| Agent ID | `nangong-01`、`zhonghe-01` |

人員管理頁新增兩個按鈕：

- **上傳卡鐘（卡鐘→雲端）**：讀 87H（卡號）＋2EH（姓名）＋8FH（人臉）→ `POST /api/v1/agents/{agent_id}/people/batch`，**一律 `force=true`（以本機為準）**，每次都讀取全部人臉。
  - 姓名不同就覆蓋雲端；本機姓名空白時保留雲端姓名，不清空。
  - 本機沒有人臉時保留雲端人臉，不主動清除；本機有人臉且與雲端不同就覆蓋。
- **下載雲端（寫入卡鐘）**：只 `GET /roster` 後按 `card_uid` 套用（新增、更新姓名、更新人臉）；**不刪除**卡鐘多出來的人，也不上傳。人臉只讀雲端已有臉者來比對，其餘不讀臉。
- **單人人臉／人員上傳**：人員管理頁輸入位址，先讀取該位址人員與是否有人臉 → 有臉跳確認、沒臉顯示「沒有註冊臉部特徵，是否重新存取」→ 確定才以 `force=true` 上傳該人。
- **新增／匯入後自動上傳**：寫入卡鐘取得 ACK 後，自動把該筆以 `force=true` 單筆上傳雲端（不重讀全部人臉）。
  - 姓名空白不覆蓋雲端姓名（雲端 `name_writable` 保護）。
  - 未設定雲端或上傳失敗只寫入紀錄，不影響卡鐘寫入結果、不重試。
  - 雲端已有同卡號時姓名會被這筆覆蓋（新增畫面的姓名優先）。
- **新增同卡號＝強制覆蓋**（2026-12-10）：第一次按只提醒，再按一次才寫入既有位址。
  - 保留 PIN／群組／到期日，改寫姓名，並**清除卡鐘與雲端的人臉**（新增畫面沒有臉，留著會和新人對不上）。
  - 清除後該人需重新註冊人臉；此行為由操作者自行確認。
  - CSV 匯入不套用（同卡號仍略過），避免一次覆蓋大量資料。
- **以本機為準**：已移除勾選框；「上傳卡鐘」固定以本機為準覆蓋雲端姓名／人臉（批次層級）。「下載雲端」不帶 force，也不清臉。
- **每日定時排程**：`[checkbox] 定期上傳（卡鐘→雲端）每日 [HH] 時 [MM] 分`、`[checkbox] 定期下載（雲端→卡鐘）每日 [HH] 時 [MM] 分`；只在指定 `HH:MM` 當下觸發，錯過不補跑（程式沒開就不執行）。

規則：

- `card_uid` 是唯一鍵；姓名只用來判斷是否重寫 2EH。
- 人臉以卡鐘上實際的 `face_sha256` 與服務比對；不同或本地沒有臉才重寫（不再信任 `sync_state.json` 的舊 hash）。
- 位址以本機 87H 為準；新人才配空位，不會蓋掉不同卡號的人。
- 同步結束的寫入紀錄會列出**逐筆失敗明細**（卡號／位址／原因），不再只有「失敗 N」。
- 全量人臉同步較慢（每人約 1.5 秒），建議先用少數人員測試。

### 9) UI 操作更新（v0.0.9）

- **重新整理清單**：每列顯示 `Face=true` / `Face=false`。人臉探測是逐位址重開暖機連線（間隔 500ms），實測每位址約 1.5 秒；單一位址逾時 30 秒、失敗重試一次，仍失敗只寫 `ERROR` 到 `face.log` 並當無臉繼續，不會中斷整批。
- 清單按鈕由「載入」改為「**編輯**」。
- **定時同步卡鐘**（2026-12-10）：設定頁 checkbox，預設不啟用；只保留這一種定時功能。
  流程＝讀卡鐘 → 上傳雲端 → 下載名冊 → 寫回卡鐘（缺的人新增、姓名不同改名、臉不同重寫；不刪人）。
  期間顯示 Loading 遮罩約 1 分鐘；卡鐘上刪除的人會被雲端名冊加回來。
  同步進行中會鎖住下一輪（跑完才重新計時），即使同步時間超過間隔也不會連環觸發。
  同步期間「上傳卡鐘」／「同步卡鐘」按鈕會變灰；「重新整理姓名」（純讀取）會排隊等同步結束後執行，不會被覆蓋。
- **卡鐘重開機**：移到頁籤列「設定」右側（A6 FD），二次確認；卡鐘會離線約 30 秒。
- **開機自動啟動**（2026-12-13）：設定頁 checkbox，勾選後**立即生效**（不用按儲存、不需管理員權限），
  寫入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`；取消勾選即刪除該登錄值。
  實際時機是「使用者登入 Windows 後」自動開啟本程式（電腦重開後會自動登入該使用者的情況才等於開機啟動）。
  程式檔案搬位置後要再勾一次（登錄值記的是當時的 exe 路徑）。
  程式啟動時一律以 **exe 所在目錄**為工作目錄（`config.json`、`spool`、`logs` 都跟著 exe），
  因為由登錄檔啟動時工作目錄是 `C:\Windows\System32`，寫不進檔案會直接結束。
  若啟動仍失敗，`logs\startup-error.log`（exe 旁邊）會留下錯誤內容。
- 人員管理頁的長時間操作（新增、更新、刪除、匯入、重新整理、匯出、上傳、同步）期間，會顯示**全螢幕 Loading 遮罩**（`Loading...` ＋目前狀態），並擋住所有點擊（含頁籤、卡鐘重開機）。
- **收集診斷**：人員管理頁按鈕，產出 `logs\diag_<時間>.txt`（設定摘要、金鑰遮蔽、最近 50 筆寫入紀錄、`face.log` 最近 500 行），供回報時直接寄出。
- **人臉同步追蹤**：每次讀／寫人臉的每個 200-byte 區塊都會寫入 `logs\face.log`（時間、位址、offset、回應碼、耗時、錯誤）。
- 若人臉寫入中斷，現在會自動**重連並整筆重做一次**；仍失敗才回報（訊息為「重試後仍失敗：…（首次：…）」）。

### 10) 今日問題與處理（2026-12-05）

#### A. 手動新增卡號失敗（中和）

- 輸入 `00000000ACBD12FT`，`T` 不是 HEX，解析失敗。
- 舊版錯誤只寫在 `status_line`，人員管理頁看不到，所以「處理中…」消失後像沒反應。
- v0.0.6：新增前先驗證卡號，錯誤立即顯示並寫入「寫入紀錄」。
- 卡號只接受 `0-9`、`A-F`；也可用 `site:card` 十進位或從「最近刷卡」複製 UID。

#### B. 中和同步後沒有人臉

- v0.0.6 用 `sync_state.json` 的 hash 判斷是否跳過人臉；狀態檔跨機複製或過期時，明明卡鐘沒臉卻被跳過。
- v0.0.7：改讀卡鐘上**實際人臉 hash**（8FH `0x33`），本地沒有或不一樣才重寫；不再信任狀態檔。
- 中和 `0x31`（人臉計數）回 NACK、`0x21 = 4`；`0x21` 是**指紋**計數，不是人臉。
- 判斷某人有沒有臉，改用 8FH `0x33` 第一段探測；不要依賴 per-address `0x31`。
- 兩台 `info` 都是 `0xC3 (AR821EFv5)`、韌體 `0x46`；型號不是問題。

#### C. 人臉寫到第四段 timeout（600/784）

- 中和第一次寫入在最後 184 bytes 等不到 ACK；殘缺模板會卡住後續寫入。
- 重開卡鐘（A6 FD）後，同一份模板可正常寫完 784/784，`read-back match: true`。
- 測試工具可用 `--timeout 20`；若仍 timeout，先重開卡鐘再試。
- 教訓：人臉寫入中斷後不要直接重試，先 reboot 清掉半寫入狀態。

#### D. 雲端服務部署

- log 出現 `upload received (stub)` 代表遠端還是舊 binary。
- 必須先跑 `build_linux_binary.bat`，再跑 `gcp_deploy.bat`；順序顛倒會上傳舊檔。
- 新版啟動 log 會有 `db=/data/clock.db`，且 `data/clock.db` 會出現。
- SQLite 檔在容器內由 root 建立；主機備份需 `sudo` 或改用容器內的 `sqlite3`。

#### E. UI 操作

- 「重新整理清單」會逐人探測人臉，顯示 `Face=true/false`；人數多時較慢。
- 「載入」改為「編輯」。
- 設定頁新增定時同步（預設關閉）與間隔分鐘；原「定時上傳」已於 2026-12-10 移除。
- 「卡鐘重開機」移到頁籤列「設定」右側。
- 長時間操作期間所有按鈕變灰並顯示「處理中…」。

**重要結論（校正先前假設）**

1. 寫入型指令（`83H/84H/85H/87H/2EH`）**在一般 TCP 指令埠（1621）就能用，走的是普通 TCP 長連線 + ACK**，
   **不需要** 8033「雙向 hosting」模式。
2. `83H/84H` 下載的人員記錄為 **26 bytes**（開頭 2 bytes 為人員位址）；
   `87H` 回讀為 **24 bytes 且不含位址**（其餘欄位位移相同）。
3. 位址與 UID 皆為**大端順序**（與 8031 TEXT 事件中看到的 `00000000D4B81403` 相同），
   `--addr-order be` / `--uid-order be` 是正確的。
4. `87H` 多筆讀取上限 **10**（`nums>10` 回應截斷）；`85H` 整表清除（`0~16383`）耗時 >3s、可冪等重送（掃描工具已自動降級）。
5. 姓名以 `2EH` 寫入（User Alias，Big5、16 bytes），與卡片（`84H`）分開寫；離線回讀姓名工具未實作，以後台顯示為準。
6. 本機 RTC 顯示 `2010-11-09`，**`occurred_at` 不可直接信任**，驗收前需先校時（23H 或網頁）。

### 11) 今日問題與處理（2026-12-10）

#### A. 中和上傳後雲端沒有被覆蓋

- 中和「上傳卡鐘」沒勾「以本機為準（覆蓋雲端）」→ 雲端 `updated=0`，維持南工版本。
- 覆蓋是批次層級；確認 log 的 `upload stored`（`updated=N`）與 roster 版本是否 +1。

#### B. 刪除人員後位址留下舊名字（後台顯示 `Invalid` 但有名字）

- 實機 85H 不會清 alias；`delete_user()` 已補 2EH 寫 16 bytes `0x00`。
- 現場可用 `python tools/punch_admin.py clear-alias --addr N --yes` 單獨清。

#### C. 人臉同步失敗（本次核心）

三個獨立問題疊在一起：

1. **最後一段 ACK 要 3～4 秒**（實測 3204～3747ms；其餘三段 4～170ms）。3 秒 timeout 永遠逾時。
   → 最後一段改用 10 秒（`FACE_FINAL_TIMEOUT`）。
2. **逾時會留下半套模板**，之後 8FH 讀取出現「一次 `0x05`、一次逾時」的交錯，看起來像卡鐘沒臉。
   → 清空重建人臉後恢復正常；`0x05` 代表真的沒臉。
3. **87H 大量讀取後同一條連線送人臉指令會被吃掉**（刪除直接逾時）。
   → 掃描後斷線、每張臉開新連線並等 500ms、刪除後等 500ms、失敗整筆重試一次。

驗證（南工教室，AR-821EFv5／4V6）：

- `face_copy.exe import-faces --yes` → 4/4 成功、失敗 0（最後一段 ACK 3.2～3.7 秒）。
- `face_copy.exe diag --gap-ms 500` → 只有位址 8/9/16/19 有 `DATA 200B`，其餘 23 個 `0x05`；完整讀 784 bytes 成功。
- Agent 同步 → `更新人臉 4、失敗 0`。

> 協定層的實測數據與教訓見 `protocol.md` §11（第 12、13 點）與 §14。

### 12) 今日問題與處理（2026-12-13）

#### A. 新增第 301 人以後失敗

- 掃描上限原本寫死 300 → 改 `0x3FFF`（16383），符合容量模式 16384。
- 新增前先用 `12H 15H` 讀「目前註冊人數」當搜尋上限，讀不到才退回 2048。
  實機（中和）回 `357`；`12H 19H` 回容量模式 `00`（= 16384）。

#### B. 同步卡在 2041/2048 不結束

- `read_users` 尾端回 0 筆時 `addr += 0` 造成無限迴圈 → 已修正，且讀滿即停。

#### C. 同步太久、看不出進度

- Loading 遮罩改顯示目前數量：`寫入卡鐘 n/N`、`尋找空位：位址 N`、`讀取卡鐘 位址 N/M`、
  `讀取人臉 n/N`、`套用卡鐘：人臉 n/N`（`src/progress.rs` 全域字串，UI 每 300ms 更新）。
- 人臉只讀「雲端沒有的人」與「雲端已有臉的人」；雲端有人但沒臉就跳過（人臉以雲端為準）。
  只有強制上傳才全讀。

#### D. 重開機後中轉程式沒起來、後台收不到資料

- 設定頁新增「開機自動啟動」：勾選立即生效，寫
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（不需管理員，登入後啟動）。
- **根因**：由登錄值啟動時工作目錄是 `C:\Windows\System32`，`./spool` 寫不進去，
  程式在沒有主控台的情況下靜默結束（exit code 1）。
  → 啟動時一律 `set_current_dir(exe 所在目錄)`；`config.json`／`spool`／`logs` 都跟著 exe。
  → 啟動失敗改寫 `logs\startup-error.log`（exe 旁邊），不再無聲消失。
- 驗證（2026-12-13，兩間教室）：登錄值指向實際 exe、`Get-Process` 路徑一致、
  重開機後自動啟動成功。

#### E. 唯讀探測工具

- `read_capacity.exe`（`src/bin/read_capacity.rs`）：`24H` 暖機、`12H/15H`、`12H/19H`、
  `8F 31/21` 總數與逐位址查詢，支援 `--raw`、`--addr`，只用於確認卡鐘狀態，不寫入。
- `12H/15H` 回報的人數**不一定等於實際筆數**（南工 589＝實際；中和 593＝實際 589＋4 個空位），
  只靠它收尾會在中和一路掃到 16383。已加第二個結束條件：連續 200 個位址都空即停
  （`MAX_EMPTY_BATCHES`）。

### 13) 今日問題與處理（2026-12-14）

#### A. 匯出 CSV 時「讀取完成」跟存檔視窗同時跳

- `ExportUsersResult(Ok)` 改成先 `people_busy = false` ＋ `progress::clear()` ＋
  狀態列「讀取完成 N 人，請選擇存檔位置…」，最後才開存檔視窗。

#### B. 兩間教室匯出結束點不同（南工停 601、中和掃到 16383）

- 原因同上 `12H/15H`：南工回 589（＝實際筆數）、中和回 593（實際 589＋4 個空位）。
  中和永遠湊不到 593 → 一路掃到上限才停。
- 兩台匯出 CSV 都是 **589 筆**（南工最大位址 606、中和 593），資料沒有少，只是中和多掃了
  一萬五千個空位。
- 修正：`MAX_EMPTY_BATCHES = 20`（連續 200 個位址讀不到人就當表格結束），
  原本「讀滿 15H 人數即停」保留當第一道條件。

#### C. 「南工 9 號掃出黃浩軒」查證：卡鐘上的人臉模板其實是對的

- 逐位址用 `8F 33` 讀完整 784 bytes 比 SHA-256，四個人兩台全部等於雲端 `face_sha256`：

  | 人 | 雲端 hash（前 8） | 中和位址 | 南工位址 |
  |---|---|---|---|
  | 黃浩軒 | `089af800` | 8 | 8 |
  | 賴昱名 | `8f6b973c` | 14 | 9 |
  | Morris | `72c1a19c` | 22 | 16 |
  | 蔡伯壎 | `a4d75687` | 27 | 19 |

- 雲端名冊 589 人裡只有這 4 人有臉。
- `8F 31` 人臉總數：中和 **8**、南工 **4** → 中和多 4 張，研判是舊位址殘留（未清，不影響正確位址）。
- `logs\face.log`（2026-12-10）顯示當時寫 addr 9 的最後一段 184 bytes 以 **3 秒 timeout 失敗**
  （舊版；實測要 3.2–3.7 秒）→ 當時模板不完整。12/14 版改成 `FACE_FINAL_TIMEOUT = 10s` 後才寫對。
- 待客戶現場重測：站賴昱名／黃浩軒各一次，看卡鐘顯示誰（2026-12-14 已交辦）。

#### D. `read_capacity.exe` 強化（唯讀）

- `--addr N`（可重複）：87H 人員記錄、2EH 姓名（中文用 Big5 解）、8F 31 該位址人臉數。
- `--face-hash N`（可重複）：8F 33 四段讀滿 784 bytes，印 `sha256` 直接跟雲端比對。
- **卡鐘同時只接受一條連線**：程式若還開著舊連線又開新連線，新連線會立刻被關
  （`connection closed by clock`）。讀人臉前要先 `drop` 原連線。
- `8F 33` 對「沒有臉」的位址可能不回覆（要等逾時）或回 `0x05`，所以**不適合逐位址全表掃描**，
  改成只查已知位址。

### 14) 刪除人員時可同步刪除雲端名冊（2026-12-16）

- 雲端 `clock-cloud-service` v0.3.0：新增 `DELETE /api/v1/people/:card_uid`（X-Api-Key 驗證），
  直接 `DELETE FROM people`；真的刪到 1 筆才 `version + 1`，重複刪回 200 不 bump（idempotent）。
- **移除 `deleted` flag**：schema、`roster` SQL、`RosterPerson`、Agent 端 `filter(|p| !p.deleted)` 全部拿掉。
  （之前軟刪的 row 上傳時 `UPDATE` 不動 `deleted`，所以永遠復活不了；硬刪後重新上傳會正常 `INSERT`。）
- 舊 DB 的 `deleted` 欄位留著不影響（不再讀寫）。上線前先查 `SELECT card_uid, name FROM people WHERE deleted=1`，
  有資料要 `DELETE FROM people WHERE deleted=1`，否則拿掉過濾後會重新出現在名冊。
- **部署順序：先升 Agent，再升雲端。** 舊 Agent 反序列化名冊需要 `deleted` 欄位，新雲端不送會解析失敗。
- Agent `punch-clock-tcp-receiver` v0.1.5：卡鐘刪除成功後，若「設定」的雲端 Endpoint／API Key／Agent ID 都有填，
  人員管理頁出現提示列：「已從卡鐘刪除「姓名」。要一併從雲端名冊刪除嗎？[是，同步刪除雲端][否，只刪本機]」。
  按「是」呼叫 DELETE API（期間鎖按鈕）；失敗只顯示訊息，本機已刪不可回滾。
- 行為說明：刪除是從卡鐘（地端）觸發；其他教室卡鐘若還有此人，下次同步上傳會再把他寫回雲端，不同步刪除其他教室卡鐘。
- v0.1.6：雲端刪除提示未回答前，刪除按鈕停用，避免連續刪除時提示被下一筆清掉（曾造成 5 筆只送出 2 筆 DELETE）。

### 15) 人臉讀取修正、單人上傳與上傳／下載／每日排程重構（2026-12-23）

- **人臉漏傳修正**：舊 `face.log` 顯示逐人重開 TCP 連線會被卡鐘交錯回 `0x05`／逾時；改為 `read_faces` 共用同一條暖機連線整批讀臉，`probe_faces` 探測（v0.1.10 起改每位址重開暖機連線，見下）、`read_face` 失敗（含 `0x05`）重連重試一次，人臉每段逾時改 5 秒；`snapshot` 整批讀臉且連線失敗直接報錯。
- **單人人臉上傳**：新增 `cloud::upload_person` 與 UI 位址欄；先讀該位址人員與是否有人臉 → 彈窗確認（無臉時詢問是否重新存取）→ 確定才上傳該人。
- **上傳卡鐘**：一律 `force=true`，每次讀所有人員與人臉；本機空姓名保留雲端姓名、本機沒臉保留雲端人臉、有人臉且不同則覆蓋。雲端 `clock-cloud-service` v0.3.1 同步修正 `name_writable`（force 時空姓名不覆蓋）。
- **同步卡鐘改為下載雲端（寫入卡鐘）**：移除同步流程的上傳階段與 `cloud::sync`，改為 `cloud::download`＝`roster` + `apply`；只新增／更新，不刪卡鐘多出來的人。
- **定時排程**：移除 `config.cloud.auto_sync`、`interval_minutes`，改為兩個獨立設定 `auto_upload`、`auto_download`（各含 `enabled`、`time`）；UI 輸入框拆成時／分兩欄，只保留數字、最多 2 碼，儲存時單碼自動補零並驗證 00:00～23:59；時間只在指定分鐘命中時觸發，不補跑。舊 config 的 `auto_sync`／`interval_minutes` 與舊版布林 `auto_upload` 均可正常讀取（排程視為未啟用）。
- 驗證：Agent `cargo test` 67 passed、2 passed；Cloud `cargo test` 5 passed；雲端 v0.3.1 已部署 GCP VM。
- **v0.1.8～v0.1.10 重新整理清單人臉掃描修正**（南工實測 639 人通過）：
  - `read_users` 不再依 12H/15H 回報人數提前結束（南工回報 589、實際 639，後段人員會被漏掉）；改為掃到 NACK 或連續 200 個空位址才停。
  - `probe_faces` 每個位址寫入 `face.log`（`probe face addr=... none/HAS/ERROR`）並更新進度；共用連線會被卡鐘拖到約 1 秒且連線會失效，改為每位址重新開暖機連線（沿用 `open_face_conn` 的 500ms 間隔），`0x05` 直接視為無臉不再立刻重送。
  - 人臉探測逾時獨立為 `FACE_PROBE_TIMEOUT` 30 秒（原 5 秒），單一位址重試一次仍失敗只記 `ERROR` 並當無臉繼續；`OP_TIMEOUT` 3→5 秒、`CONNECT_TIMEOUT` 3→10 秒；UI 等待上限 1800→7200 秒。
  - 版本定為 v0.1.10。
- **v0.1.11 人臉快取與上傳讀臉修正**（南工實測上傳與快取通過）：
  - 新增 `face_index.json`（與 `sync_state.json` 同目錄）：記錄 uid → 卡鐘是否有人臉。「重新整理清單」完成後寫入全部結果（掃描失敗者不寫）、上傳讀臉後更新、單人上傳成功與下載雲端寫入人臉後記為有臉。
  - 「上傳卡鐘」只讀快取未記為沒臉的人（有人臉或未知），其餘跳過；若在卡鐘直接新增人臉，需再按「重新整理清單」更新快取。
  - `read_faces` 每讀完一個位址就更新 `讀取人臉 n/N`；`0x05` 直接視為沒臉不再重試（原本白等一倍）；讀人臉的請求逾時改用 30 秒。`upload_only`／單人上傳／下載共用同一套快取。
  - 驗證：南工教室「重新整理清單」「上傳卡鐘」與 `face_index.json` 通過；中和教室「下載卡鐘」通過。
- **v0.1.12 UI 版面重排 Phase 1**（依 `問題與討論/style_layout調整_261223.md`，實機操作滿意）：
  - 新增 `src/theme.rs`（Slate Dark + Indigo 色票與自訂 Theme）與 `src/styles.rs`（卡片、按鈕 Primary／Secondary／Tab／Danger、輸入框、Checkbox、PickList、選單、TextEditor 的 hover／pressed／disabled 樣式），色碼集中管理。
  - Header：狀態圓點、副標、版本號、右側獨立的 Danger「卡鐘重開機」按鈕；分頁改為膠囊樣式。
  - 監控頁：上方 4 格指標（使用既有資料：卡鐘連線、GCP、人資、最後刷卡），下方左右 2 欄（系統與通道卡片、即時紀錄卡片）。
  - 人員管理頁：上方 2 欄卡片（人員表單；批次同步分成檔案批次／整機同步／單人人臉三群組），下方全寬人員表格卡片（固定欄寬＋Face 狀態色）與寫入紀錄卡片；整頁可捲動。
  - 設定頁：子分頁（連線與卡鐘／雲端與人資端點／排程與開機）＋固定底部儲存列與狀態訊息；輸入欄位改 2 欄網格。
  - 預設視窗大小改 `1180×680`（最小 `1024×620`）；卡鐘讀寫、雲端同步、排程與設定邏輯均未更動。
  - 驗證：`cargo test` 67 passed、2 passed；使用者實機操作 UI 滿意。
  - 尚未納入（Phase 2）：KPI 真實計數（今日轉抛數／錯誤重試）、寫入紀錄可折疊＋開啟診斷資料夾、API Key 遮罩切換、未儲存變更 dirty badge。

### 16) 新增人員找空位跳號修正（2026-12-25）

- 現象：新增人員（位址留空）時位址跳號（如 594、596、598…，中間空洞未用），像是直接接在最後一筆後面。
- 原因：`find_free_addr` 解析 87H 回覆時未去掉首位 `Source ID`，24-byte 記錄整批錯位 1 byte，`is_empty_record` 判斷不到空槽；且 `r.data.len() % 24` 恆為 1 使 `batch` 被降為 1、`chunks(24)` 多算 1 個殘塊，位址每次 +2 前進。
- 修正（`src/punch_writer.rs`）：新增 `reply_records` 先去掉 Source ID 再以 `chunks_exact(24)` 切完整記錄；`truncated` 改以去頭後長度判斷，`got < requested` 用原始 batch 比較；`find_free_addr` 起始位址 `max(1)` 確保跳過位址 0。單筆新增、CSV 匯入、雲端下載新增共用此流程：一律從位址 1 往下找最小空位，前面全滿才往後接。
- 測試：新增 `reply_records_skips_source_byte_and_detects_empty_slot`；`cargo test --offline` 68 passed、2 passed；使用者實機新增測試通過。
- 版本號維持 v0.1.12（依指示先不進版）。

### 17) 依位址載入單一人員與版本 v0.1.13（2026-12-25）

- 需求：更新或刪除人員原本要先按「重新整理清單」等全機掃描（含人臉約 10～15 分鐘）；改為可只讀單一位址。
- 人員管理頁位址欄旁新增「依位址載入」按鈕（`Message::LoadByAddr`）：位址需為 1～16383，呼叫 `ReadPeopleWithFaces` 只讀該位址（87H＋2EH＋該位址人臉探測約 1～2 秒），完成後帶入表單並進入編輯狀態，即可按「更新人員」「刪除人員」；刪除仍會詢問是否同步刪除雲端名冊。
- 讀到的人員若已在「已註冊人員」清單中則替換該列；不在清單中則加入並依位址排序（`Message::LoadByAddrDone`）。位址沒有人員或讀取失敗時顯示訊息、不更動表單。
- 未新增「輸入位址直接刪除」按鈕（依討論）；卡鐘操作後約 5 秒「輪詢中斷」重連為 worker 釋放單一連線的既有行為、不缺刷卡資料，依使用者決定不修改。
- 版本：`Cargo.toml`／`Cargo.lock` 進版至 **v0.1.13**（內含 §16 找空位修正）；`cargo test --offline` 68 passed、2 passed；使用者實機測試通過。

---

## 7. GCP JSON Protocol（完整契約；唯一權威）

> 本節統整原散落於 `PRD.md` §5、`PRD_punch_class_integration.md` §3/§10、`backend_punch_api.md` 之
> `GcpPunchEvent` 欄位定義、傳輸／認證、回應格式、冪等／重試契約。Schema 版本規則：`gcp.punch.event.v1`，
> 任何新增欄位採向後相容（optional），不可刪除既有欄位。

### 7.1 單筆事件物件 `GcpPunchEvent`

單筆事件封包在 HTTP 固定包一層：`POST {endpoint_url}`，body `{"events": [ … ]}`。實機樣本（2026-09-25，card `FD6374F6`）：

```json
{
  "events": [
    {
      "schema_version": "v1",
      "event_id": "e92e2a62-5cfd-4ead-a60d-8168c1f867b5",
      "message_type": "punch_event",
      "occurred_at": "2026-09-25T22:30:23+08:00",
      "received_at": "2026-09-25T14:30:25.559073+00:00",
      "device": { "maker": "SOYAL", "model": "AR837EF", "node_id": 0, "ip": "192.168.1.127", "source_sub_code": 17, "port_number": 17, "classroom": "中和教室" },
      "event":  { "function_code": 11, "event_code": "M11", "description": "Normal Access", "door_no": 1 },
      "card":   { "uid_hex": "00000000FD6374F6", "uid_decimal": 4251153654, "card_number_hi": 64867, "card_number_lo": 29942, "site_code": 64867, "card_code": 29942 },
      "person": { "alias": "", "user_id": null },
      "punch":  { "punch_type": "check_out", "duty_code": null, "duty_label": null },
      "ingested_by": { "receiver_id": "punch-clock-01" },
      "raw_message": "26'09/25 22:30:23 [000.17:0B](1)00000000FD6374F6 (M11)Normal Access"
    }
  ]
}
```

系統事件（無卡，例：M24 開機）時 `card` 全空，`port_number`/`site_code`/`card_code` 為 `null`：

```json
{
  "events": [
    {
      "schema_version": "v1",
      "event_id": "b32f8246-0ac1-4870-9e3b-f26ae18ad378",
      "message_type": "punch_event",
      "occurred_at": "2026-09-25T21:59:31+08:00",
      "received_at": "2026-09-25T13:59:51.462279+00:00",
      "device": { "maker": "SOYAL", "model": "AR837EF", "node_id": 1, "ip": "192.168.1.127", "source_sub_code": 17, "port_number": null, "classroom": "中和教室" },
      "event":  { "function_code": 24, "event_code": "M24", "description": "Controller Power On", "door_no": 0 },
      "card":   { "uid_hex": "", "uid_decimal": null, "card_number_hi": null, "card_number_lo": null, "site_code": null, "card_code": null },
      "person": { "alias": "", "user_id": null },
      "punch":  { "punch_type": "unknown", "duty_code": null, "duty_label": null },
      "ingested_by": { "receiver_id": "punch-clock-01" },
      "raw_message": "26'09/25 21:59:31 [001.17:18](0) (M24)Controller Power On"
    }
  ]
}
```

> `occurred_at` **必帶時區**（`+08:00`），來源為機端 RTC（**需校時**）；`received_at` 為接收端時鐘（RFC3339，可含小數秒，如實機樣本為 UTC）。

### 7.2 欄位定義

| 欄位 | 型別 | 必填 | 說明 |
|---|---|---|---|
| `schema_version` | string | 是 | 固定 `v1` |
| `event_id` | string (uuid) | 是 | 接收端產生之唯一 ID（冪等識別，重試／spool 沿用） |
| `message_type` | string | 是 | 固定 `punch_event` |
| `occurred_at` | string ISO8601 | 是 | 機端刷卡時間＋設備時區偏移（**帶 `+08:00`**；機端 RTC 需校時） |
| `received_at` | string ISO8601 | 是 | 接收端時間 |
| `device.maker` | string | 是 | 固定 `SOYAL` |
| `device.model` | string | 是 | 設備型號，由設定提供 |
| `device.node_id` | int | 是 | 機端 Node ID（`[001...]`） |
| `device.ip` | string | 是 | 連線來源 IP |
| `device.source_sub_code` | int | 是 | TEXT `[ ]` 中間欄＝**Port Number**（`881E §4.1 Data 8`：17 主埠、18 WG1、19 WG2、1~16 多門子機）。欄位名沿用 v1 實作，語意化別名見下行，**不刪除** |
| `device.port_number` | int\|null | 否 | 與 `device.source_sub_code` 同值之語意化別名。**v1.6 已產生**（無值時 `null`） |
| `device.classroom` | string\|null | 否 | 教室/地點；由 receiver GUI 設定（`config.json` 的 `device.classroom`）。未設定時 `null`。**2026-12-04 新增** |
| `event.function_code` | int | 是 | 十進位事件碼（M 碼數值） |
| `event.event_code` | string | 是 | `M{code}` |
| `event.description` | string | 是 | 事件描述（機端提供者優先，缺省用內建對照表） |
| `event.door_no` | int\|null | 否 | `( )` 內之門號 |
| `card.uid_hex` | string | 是 | 8 bytes Tag UID HEX（大端呈現 16 碼）；bit31~16 = **Site Code**、bit15~0 = **Card Code** |
| `card.uid_decimal` | int\|null | 否 | HEX 之 u64 十進位 |
| `card.card_number_hi` | int\|null | 否 | Tag UID bit31~16（＝Site Code，十進位） |
| `card.card_number_lo` | int\|null | 否 | Tag UID bit15~0（＝Card Code，十進位） |
| `card.site_code` | int\|null | 否 | `card_number_hi` 之語意化別名。**v1.6 已產生** |
| `card.card_code` | int\|null | 否 | `card_number_lo` 之語意化別名。**v1.6 已產生** |
| `card.user_address` | int\|null | 否 | 機端人員索引（`881E §4.1 Data 9/10`；無效卡片事件時為 Tag ID bit15~08/07~00）。**TEXT 模式一律 `null`**（需 8033 HEX 或 `87H` 反查） |
| `card.user_level` | int\|null | 否 | 使用者等級（`Data 14`）。**TEXT 模式一律 `null`** |
| `person.alias` | string\|null | 否 | 用戶別名（機端顯示前綴如 `r` 未正規化；後台以卡號為準） |
| `person.user_id` | string\|int\|null | 否 | 雲端映射之學生學號（由 GCP 側填補） |
| `punch.punch_type` | string | 是 | `check_in`\|`check_out`\|`unknown`（時間窗分類，**選用**；後台課堂比對只認 `occurred_at + card`） |
| `punch.duty_code` | int\|null | 否 | Duty code（Sub Code bit7~5，0~7）。**v1（8031 TEXT）一律 `null`** |
| `punch.duty_label` | string\|null | 否 | Duty 文字（On Duty/Off Duty…）。**同上一律 `null`** |
| `ingested_by.receiver_id` | string | 是 | 接收端實例名稱 |
| `raw_message` | string | 是 | 原始接收行（保留稽核） |

> 後台解析必須**容忍缺欄位**（上表必填外皆可缺，不視為錯誤）。本系統後端（禾笙 HR v1.9）**只認 `card.uid_hex`**（缺時以 `uid_decimal` 換算），`card_number_hi+lo` / `site_code` / `card_code` 一律忽略。

### 7.2.1 教室識別 `device.classroom`（2026-12-04 新增）

- 一台中轉程式對應一間教室。教室名稱在 GUI「設定 → 教室名稱」輸入，儲存後寫入 `config.json` 的 `device.classroom`。
- 未設定或清空時，API 欄位為 `null`；後台必須容忍缺欄位。
- 後台建議：`punch_raw_events` 增一欄 `classroom`（string, nullable），直接寫入 `event.device.classroom`；`attendance_daily` 若需要「按教室查詢」再加。
- 教室名稱即識別碼：上線後改名會讓歷史資料對不上，改名時請一併更新歷史資料。
- 相容性：升級前已寫入 spool 的舊事件沒有 `device.classroom`，重送時仍可正常解析（`serde(default)`），不會被丟棄。

### 7.3 傳輸與認證

| 項目 | 值 |
|---|---|
| Method | `POST`，Path 由 `gcp.endpoint_url` 指定（後台＝`/api/v1/punch-events`） |
| `Content-Type` | `application/json` |
| 認證 | `X-Api-Key: <PUNCH_API_KEY>`（後台 `verify_punch_api_key` 對 `settings.PUNCH_API_KEY`）；或 `Authorization: Bearer <token>`（選用） |
| Body | `{"events": [GcpPunchEvent, ...]}` — 單筆或批次皆可（`batch_enabled` 時每 `batch_max_items` 或 `batch_flush_interval_secs` flush；預設關閉＝逐筆即送） |
| 401 | `X-Api-Key` 錯或未設 `PUNCH_API_KEY` → 後台回 401；正式機 `.env` 必須設置 |

### 7.4 回應格式（後台一律 HTTP 200 + per-item status）

```json
{
  "received": 2,
  "stored": 1,
  "results": [
    { "event_id": "e92e2a62-…", "status": "ok", "student_id": 12, "student_name": "王小明" },
    { "event_id": "9a7178a1-…", "status": "unknown_card", "student_id": null, "student_name": null }
  ]
}
```

`status` 共五種：

| status | 意義 |
|---|---|
| `ok` | 已存入（含更新首末筆） |
| `duplicate` | `event_id` 重送，冪等跳過、不重複計 |
| `unknown_card` | 對不到卡號，不存檔 |
| `inactive` | 非在籍，不更新 daily |
| `error` | 卡號完全無法解析 |

> 後台端點**永不回 4xx（除 429）**——若回 4xx，接收端視為永久失敗不重試、不撤 spool，需人工介入。

### 7.5 錯誤處理與冪等

- **冪等**：以 `event_id`（UUID v4）為唯一鍵；重試／spool 重送沿用同一 id → 後台回 `duplicate` 不重複入帳計次。
- **重試**：5xx／429／timeout → 指數退避（`retry_attempts`，預設 5）。
- **永久失敗**：4xx（非 429）不重試（回原 retry 錯誤）。
- **最終失敗**：落 `spool/*.jsonl`（GCP）或 `spool/hr/*.jsonl`（人資），含原 `event_id`；啟動時最佳努力 replay。
- **未設 `gcp.endpoint_url` 或 `hr.endpoint_url`**：該目的地不送；兩邊都沒設時只落 `spool/`。
- **批次**：`batch_enabled=true` 時，單筆 buffer 達 `batch_max_items` 或間隔 `batch_flush_interval_secs` flush；後台單筆／批次皆收。

---

## 8. 後台 REST API 一覽（backend 端點）

> 唯一權威：本節（統整自 `backend_punch_api.md`）。`POST /api/v1/punch-events` 的請求／回應格式與 §7 相同（後台端點回 200 + per-item status，見 §7.4）。

### 8.1 `POST /api/v1/punch-events`（中介軟體 → 後台）

- 請求：`X-Api-Key` 認證；Body `{"events": [...]}`（§7.1 格式可直接送，不用改）。
- 回應：`200 + results[]`（§7.4）。
- 必填：`event_id`、`occurred_at`、`card`；其他缺失後端 tolerant 接受。

### 8.2 `GET /api/v1/attendance/daily?punch_date=2026-09-19`（後台／老師端，JWT）

`Authorization: Bearer <JWT>`。回應 200：

```json
[
  {
    "student_id": 12,
    "student_name": "王小明",
    "card_number": "64867:29942",
    "punch_date": "2026-09-19",
    "first_punch": "2026-09-19T08:00:00+08:00",
    "last_punch": "2026-09-19T16:30:00+08:00",
    "punch_count": 2
  }
]
```

### 8.3 `GET /api/v1/student/attendance?date_from=2026-09-01&date_to=2026-09-19`（學生端，JWT）

`Authorization: Bearer <JWT>`。回應格式同上；多筆、日期倒序，最多 62 筆。

> 兩點提醒：`X-Api-Key` 錯或沒設 `PUNCH_API_KEY` 會回 401（§7.3）；`occurred_at` 一定要帶時區（`+08:00`），receiver 預設即有，沿用即可。

---

## 9. 可靠性（摘要）

- 送達失敗：指數退避重試 → spool 落盤 → 啟動補送；冪等去重、批次模式。
- 詳細契約（重試／spool／冪等／批次／回應 status）見 §7.4、§7.5。

## 10. 限制（v1）

- 僅支援 8031 **TEXT 單向**模式；8033 HEX 雙向（需 ACK）未實作（見 `PRD.md` §7）。
- 上/下班分類 `punch_type` 為時間窗啟發式（`classify.windows`），最終判定請於 GCP 側以業務規則覆核（`PRD.md` 附錄 B：TEXT 模式無 Duty code）。
- 8031 TEXT 取不到之欄位（`user_address`／`user_level`／`duty_code`／`duty_label`）一律 `null`（§7.2）。
- 人員寫入／讀取（`tools/punch_admin.py` 與 GUI 人員管理）直接操作卡鐘指令埠；人員／白名單同步之完整前提見 `PRD.md` §7。

## Note:
卡鐘預設後台: SuperAdm / 721568


禾笙SMTP(密碼)
heshengeducation@gmail.com
iopr mdzd ywtt jdhn