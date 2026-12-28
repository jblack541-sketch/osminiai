(saved => {
    if (window !== top || location.origin !== saved.origin) return;
    for (const key of ["localStorage", "sessionStorage"]) {
        const storage = window[key];
        Storage.prototype.clear.call(storage);
        for (const [name, value] of Object.entries(saved[key]))
            Storage.prototype.setItem.call(storage, name, value);
    }
})
