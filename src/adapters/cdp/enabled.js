((selector, text) => {
    const candidates = document.querySelectorAll(selector || 'button,[role="button"],input,a,label,summary');
    return Array.from(candidates).find(e => {
        if (text && (e.innerText || e.value || '').trim() !== text) return false;
        if (e.disabled || e.matches(':disabled,.disabled') || e.closest('[aria-disabled="true" i],[inert]')) return false;
        if (!e.getClientRects().length || getComputedStyle(e).pointerEvents === 'none') return false;
        if (e.checkVisibility && !e.checkVisibility({opacityProperty:true,visibilityProperty:true})) return false;
        return Array.from(e.getClientRects()).some(r => r.width && r.height);
    });
})
