"use strict";

run(async () => {
    node("h1", "Observatory shop");
    if (sessionStorage.receipt) {
        await check("order-repeat", async () => {
            const receipts = await api("/order");
            equal(receipts.length, 1);
            equal(String(receipts[0].number), sessionStorage.receipt);
            node("h2", "Receipt " + receipts[0].number);
        });
        await check("order-refund", async () => {
            await api("/order", {cancel: Number(sessionStorage.receipt)});
            equal(await api("/order"), [{number: 21, balance: 0}]);
            node("strong", "Test order cancelled. Balance $0.00");
        });
        return;
    }

    const form = node("form", "");
    form.innerHTML = '<h2>Field shirt</h2><label>Size <select name="size"><option>S<option>M<option>L</select></label>' +
        '<label><input type=radio name=color value=rust>Rust</label> ' +
        '<label><input type=radio name=color value=blue>Blue</label>' +
        '<p><label>Quantity <input name=count type=number value=1 min=1 max=4></label></p>' +
        '<label>Country <select name=country><option>US<option>CA</select></label>' +
        '<label>Postal code <input name=postal required></label><div id=region></div>' +
        '<p><label>Collect on <input name=pickup type=date></label></p><button>Place test order</button>';
    const controls = form.elements;
    let sends = 0;
    form.onsubmit = e => { e.preventDefault(); sends++; };
    let subtotal = 0, discount = 0;
    await check("order-choose", async () => {
        controls.size.selectedIndex = 1;
        controls.color[1].click();
        const options = new FormData(form);
        equal([options.get("size"), options.get("color")], ["M", "blue"]);
    });
    await check("order-count", async () => {
        controls.count.stepUp();
        subtotal = controls.count.valueAsNumber * 2250;
        equal(subtotal, 4500);
    });
    await check("order-coupon", async () => {
        const coupons = new Map();
        for (const code of ["RIDGE", "RIDGE"]) coupons.set(code, await api("/discount", {code}));
        discount = [...coupons.values()].reduce((a, b) => a + b, 0);
        equal(subtotal - discount, 4050);
    });
    await check("order-required", async () => {
        controls.postal.oninvalid = event => {
            event.preventDefault();
            event.target.focus();
        };
        form.requestSubmit();
        assert(controls.postal.validity.valueMissing && document.activeElement === controls.postal);
        equal(sends, 0);
    });
    await check("order-country", async () => {
        controls.country.onchange = () => {
            if (controls.country.value === "CA")
                $("#region").innerHTML = "<label>Province <input name=province required></label>";
        };
        controls.country.value = "CA";
        controls.country.dispatchEvent(new Event("change"));
        controls.province.value = "ON";
        controls.postal.value = "A1A 1A1";
        const fields = new FormData(form);
        equal([fields.get("country"), fields.get("province"), fields.get("postal")], ["CA", "ON", "A1A 1A1"]);
    });
    await check("order-quote", async () => {
        const first = api("/quote", {country: "US"});
        const second = api("/quote", {country: controls.country.value});
        const prices = await Promise.all([first, second]);
        equal(prices, [650, 825]);
        const quote = node("p", "Delivery $6.50", form);
        quote.textContent = "Delivery $" + (prices[1] / 100).toFixed(2);
        equal(quote.textContent, "Delivery $8.25");
    });
    await check("order-date", async () => {
        controls.pickup.value = "2027-01-25";
        equal(new FormData(form).get("pickup"), "2027-01-25");
        equal(controls.pickup.valueAsDate.getUTCDay(), 1);
    });
    await check("order-submit", async () => {
        form.requestSubmit();
        equal(sends, 1);
        const orders = await api("/order", {
            payment: "simulation", amount: subtotal - discount, options: Object.fromEntries(new FormData(form))
        });
        equal(orders, [{number: 21, balance: 4050}]);
        sessionStorage.receipt = orders[0].number;
    });
    return Boolean(sessionStorage.receipt);
});
