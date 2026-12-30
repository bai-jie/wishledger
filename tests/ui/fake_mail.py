"""假的邮箱：只会说界面测试用得到的一点 IMAP，不加密。常驻进程靠 WISHLEDGER_TEST_MAIL 连过来。"""

import email.message, email.policy, re, socketserver, threading, time

# 协议里的文件夹名 → 里面的信（收到的时间，原文）；编号就是第几封。第二个是“发票”
folders = {"INBOX": [], "&U9F5aA-": []}
code = "abcdefghijklmnop"
# 收到过的命令，登录的只记动作
heard = []
here = set()


class Mail(socketserver.StreamRequestHandler):
    def say(self, text):
        self.wfile.write(f"{text}\r\n".encode())

    def handle(self):
        here.add(self.connection)
        try:
            self.talk()
        except OSError:
            pass
        finally:
            here.discard(self.connection)

    def talk(self):
        self.say("* OK [CAPABILITY IMAP4rev1] ready")
        opened = []
        for line in self.rfile:
            tag, rest = line.decode().strip().split(" ", 1)
            word = rest.split(" ")[0]
            heard.append(word if word == "LOGIN" else rest)
            if word == "LOGIN" and not rest.endswith(f' "{code}"'):
                self.say(f"{tag} NO [AUTHENTICATIONFAILED] Login fail. <b>password</b> is incorrect")
                continue
            if word == "LIST":
                for name in folders:
                    self.say(f'* LIST (\\HasNoChildren) "/" "{name}"')
            elif word == "EXAMINE":
                opened = folders[rest.split('"')[1]]
                self.say(f"* {len(opened)} EXISTS")
                self.say("* OK [UIDVALIDITY 7] ok")
                self.say(f"* OK [UIDNEXT {len(opened) + 1}] ok")
            elif fetch := re.fullmatch(r"(?:UID )?FETCH ([\d:,]+) \((.*)\)", rest):
                self.fetch(opened, *fetch.groups())
            self.say(f"{tag} OK done")

    def fetch(self, letters, which, items):
        for part in which.split(","):
            first, _, last = part.partition(":")
            for n in range(int(first), min(int(last or first), len(letters)) + 1):
                at, raw = letters[n - 1]
                self.wfile.write(f"* {n} FETCH (UID {n}".encode())
                if "FLAGS" in items:
                    when = time.strftime("%d-%b-%Y %H:%M:%S +0000", time.gmtime(at))
                    self.wfile.write(f' FLAGS () INTERNALDATE "{when}" RFC822.SIZE {len(raw)}'.encode())
                if "HEADER.FIELDS" in items:
                    raw, name = raw.split(b"\r\n\r\n")[0] + b"\r\n\r\n", "BODY[HEADER.FIELDS (DATE FROM SENDER SUBJECT)]"
                else:
                    name = "BODY[]<0>"
                if "BODY" in items:
                    self.wfile.write(f" {name} {{{len(raw)}}}\r\n".encode() + raw)
                self.wfile.write(b")\r\n")


def start():
    """返回地址。"""
    socketserver.ThreadingTCPServer.allow_reuse_address = True
    server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Mail)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return f"127.0.0.1:{server.server_address[1]}"


def comes(*letters):
    """收件箱同时来几封信，每封是 [发件人, 主题, 正文]。"""
    new = []
    for sender, subject, text in letters:
        m = email.message.EmailMessage(policy=email.policy.SMTP)
        m["From"], m["To"], m["Subject"] = sender, "xiaoming@qq.com", subject
        m.set_content(text)
        new.append((time.time(), m.as_bytes()))
    folders["INBOX"].extend(new)


def change_code(new):
    """换一个授权码；登录着的都断开。"""
    global code
    code = new
    for s in list(here):
        try:
            s.shutdown(2)
        except OSError:
            pass
