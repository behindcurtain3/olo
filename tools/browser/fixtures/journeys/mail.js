"use strict";

run(async () => {
    node("h1", "Station mail");
    const inbox = node("section", "");
    const article = node("article", "");
    const phase = sessionStorage.mail;
    const saved = "The ridge is open.";
    const save = patch => api("/mail", patch);
    const database = () => openStore("station-mail", 1, db => db.createObjectStore("drafts", {keyPath: "subject"}));
    const readDraft = db => result(db.transaction("drafts").objectStore("drafts").get("Re: Weather report"));
    const worker = new Worker("/inbox.js");
    const load = async () => {
        const ready = nextEvent(worker, "message");
        worker.postMessage("read");
        return (await ready).data;
    };
    if (phase === "closed") {
        await check("mail-signout", async () => {
            const mail = await load();
            if (!mail.open) inbox.textContent = "Signed out";
            equal(mail, {open: false});
            equal(inbox.textContent, "Signed out");
        });
        worker.terminate();
        return;
    }
    if (!phase) {
        let mail, report;
        await check("mail-inbox", async () => {
            mail = await load();
            for (const item of mail.messages) {
                const button = node("button", item.subject, inbox);
                button.onclick = () => {
                    report = item;
                    article.textContent = item.text;
                };
                if (item.unread) button.click();
            }
            equal(report.subject, "Weather report");
            equal(article.textContent, "Snow overnight. Can we open the ridge?");
        });
        await check("mail-search", async () => {
            const query = "Rene\u0301e".normalize().toLocaleLowerCase();
            const found = mail.messages.filter(m => m.sender.toLocaleLowerCase().includes(query));
            equal(found.length, 1);
            article.textContent = "";
            inbox.children[mail.messages.indexOf(found[0])].click();
            equal(article.textContent, report.text);
        });
        await check("mail-pin", async () => {
            await save({flag: true});
            equal((await load()).flag, true);
            node("strong", "   Follow up", inbox);
        });
        await check("mail-folder", async () => {
            await save({folder: "Archive"});
            equal((await load()).folder, "Archive");
            await save({folder: "Inbox"});
            equal((await load()).folder, "Inbox");
        });
        await check("mail-reply", async () => {
            const subject = "Re: " + report.subject;
            node("h2", subject);
            const field = node("textarea", "");
            await input(field, "mail-reply", () => field.value === saved);
            const db = await database();
            await write(db, "drafts", {subject, recipient: report.sender, text: field.value});
            db.close();
            assert(!(await load()).sent, "Typing a draft sent the message");
        });
        worker.terminate();
        sessionStorage.mail = "draft";
        return true;
    }
    let draft;
    await check("mail-draft", async () => {
        const db = await database();
        draft = await readDraft(db);
        db.close();
        equal(draft.text, saved);
        node("h2", draft.subject, inbox);
        node("textarea", draft.text, article);
        equal(article.querySelector("textarea").value, saved);
    });
    await check("mail-attachment", async () => {
        const db = await database();
        draft.attachment = new File(["Ridge 12\n"], "ridge.txt", {type: "text/plain"});
        await write(db, "drafts", draft);
        draft = await readDraft(db);
        db.close();
        equal(draft.attachment.name, "ridge.txt");
        equal(await draft.attachment.text(), "Ridge 12\n");
        node("small", draft.attachment.name, article);
    });
    await check("mail-send", async () => {
        await save({sent: {to: draft.recipient, body: draft.text, file: await draft.attachment.text()}});
        const {sent} = await load();
        equal([sent.to, sent.body, sent.file], ["Renée", saved, "Ridge 12\n"]);
        node("strong", "   Sent", article);
    });
    await check("mail-delete", async () => {
        const {messages} = await load();
        await save({trash: messages.slice(0, 1), messages: messages.slice(1)});
        const updated = await load();
        equal(updated.messages.map(m => m.subject), ["Duty roster"]);
        equal(updated.trash[0].subject, "Weather report");
    });
    await save({open: false});
    worker.terminate();
    sessionStorage.mail = "closed";
    return true;
});
