// Tests of the test kit.
t("the kit runs", () => [1, "a"], [1, "a"]);
ta("and waits", async () => { await 0; return 2; }, 2);
