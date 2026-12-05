import SafariServices
import SwiftUI
import WebKit

/// The desktop's phone page in a web view. Pairing keys live in the page's own storage
/// (IndexedDB of the host's origin), kept by the default persistent data store.
struct PhoneWebView: UIViewRepresentable {
    let url: URL
    let reloadToken: Int
    var onState: (LoadState) -> Void

    enum LoadState: Equatable {
        case loading
        case loaded
        case failed(String)
    }

    func makeCoordinator() -> Coordinator { Coordinator(self) }

    func makeUIView(context: Context) -> WKWebView {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .default()
        config.allowsInlineMediaPlayback = true
        config.defaultWebpagePreferences.allowsContentJavaScript = true
        #if DEBUG
        // Page errors and failed requests go to the device log (`SeeAgentsWeb:`).
        let hook = """
        (function(){const post=(k,a)=>{try{webkit.messageHandlers.log.postMessage(k+' '+Array.from(a).map(x=>{try{return typeof x==='string'?x:JSON.stringify(x)}catch(e){return String(x)}}).join(' ').slice(0,800))}catch(e){}};
        ['error','warn'].forEach(k=>{const o=console[k];console[k]=function(){post(k,arguments);o.apply(console,arguments)}});
        addEventListener('error',e=>post('onerror',[e.message,e.filename,e.lineno]));
        addEventListener('unhandledrejection',e=>post('rejection',[String(e.reason&&e.reason.stack||e.reason)]));
        const f=window.fetch;window.fetch=function(i,o){return f.apply(this,arguments).then(r=>{if(!r.ok)post('fetch',[r.status,String(i&&i.url||i)]);return r},e=>{post('fetchfail',[String(i&&i.url||i),String(e)]);throw e})};})();
        """
        config.userContentController.addUserScript(WKUserScript(source: hook, injectionTime: .atDocumentStart, forMainFrameOnly: true))
        config.userContentController.add(LogSink(), name: "log")
        #endif
        let web = WKWebView(frame: .zero, configuration: config)
        #if DEBUG
        web.isInspectable = true
        #endif
        web.isOpaque = false
        web.backgroundColor = UIColor(red: 38.0 / 255.0, green: 38.0 / 255.0, blue: 36.0 / 255.0, alpha: 1)
        web.scrollView.backgroundColor = web.backgroundColor
        // SwiftUI handles the container/keyboard; the phone page handles the
        // remaining visual viewport and CSS safe-area insets.
        web.scrollView.contentInsetAdjustmentBehavior = .never
        web.allowsBackForwardNavigationGestures = false
        web.navigationDelegate = context.coordinator
        web.uiDelegate = context.coordinator
        let refresh = UIRefreshControl()
        refresh.addTarget(context.coordinator, action: #selector(Coordinator.pulled(_:)), for: .valueChanged)
        web.scrollView.refreshControl = refresh
        context.coordinator.web = web
        context.coordinator.load(url)
        return web
    }

    func updateUIView(_ web: WKWebView, context: Context) {
        let c = context.coordinator
        c.parent = self
        if c.loadedURL != url || c.reloadToken != reloadToken {
            c.reloadToken = reloadToken
            c.load(url)
        }
    }

    final class Coordinator: NSObject, WKNavigationDelegate, WKUIDelegate {
        var parent: PhoneWebView
        weak var web: WKWebView?
        var loadedURL: URL?
        var reloadToken: Int

        init(_ parent: PhoneWebView) {
            self.parent = parent
            self.reloadToken = parent.reloadToken
        }

        func load(_ url: URL) {
            loadedURL = url
            parent.onState(.loading)
            web?.load(URLRequest(url: url, cachePolicy: .reloadRevalidatingCacheData, timeoutInterval: 30))
        }

        @objc func pulled(_ sender: UIRefreshControl) {
            web?.reload()
            sender.endRefreshing()
        }

        private func sameOrigin(_ url: URL?) -> Bool {
            guard let url, let home = loadedURL else { return false }
            return url.scheme == home.scheme && url.host == home.host && url.port == home.port
        }

        // Links that leave the desktop's page open in Safari, never inside the app.
        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction,
                     decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
            let url = action.request.url
            if url?.scheme == "about" || sameOrigin(url) {
                decisionHandler(.allow)
                return
            }
            decisionHandler(.cancel)
            if let url, ["http", "https"].contains(url.scheme?.lowercased() ?? "") {
                openOutside(url)
            }
        }

        func webView(_ webView: WKWebView, createWebViewWith configuration: WKWebViewConfiguration,
                     for action: WKNavigationAction, windowFeatures: WKWindowFeatures) -> WKWebView? {
            if let url = action.request.url { openOutside(url) }
            return nil
        }

        private func openOutside(_ url: URL) {
            guard let root = topController() else { UIApplication.shared.open(url); return }
            root.present(SFSafariViewController(url: url), animated: true)
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            parent.onState(.loaded)
        }

        // iOS kills the page's process while the app is in the background; without
        // a reload the web view stays blank on return.
        func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
            if webView.url != nil {
                parent.onState(.loading)
                webView.reload()
            } else if let url = loadedURL {
                load(url)
            }
        }

        func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
            report(error)
        }

        func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!,
                     withError error: Error) {
            report(error)
        }

        private func report(_ error: Error) {
            let ns = error as NSError
            if ns.code == NSURLErrorCancelled { return }
            parent.onState(.failed(ns.localizedDescription))
        }

        // The page may ask for confirmation (deleting, rewinding); show native dialogs.
        func webView(_ webView: WKWebView, runJavaScriptAlertPanelWithMessage message: String,
                     initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping () -> Void) {
            let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: "확인", style: .default) { _ in completionHandler() })
            present(alert, orElse: completionHandler)
        }

        func webView(_ webView: WKWebView, runJavaScriptConfirmPanelWithMessage message: String,
                     initiatedByFrame frame: WKFrameInfo, completionHandler: @escaping (Bool) -> Void) {
            let alert = UIAlertController(title: nil, message: message, preferredStyle: .alert)
            alert.addAction(UIAlertAction(title: "취소", style: .cancel) { _ in completionHandler(false) })
            alert.addAction(UIAlertAction(title: "확인", style: .default) { _ in completionHandler(true) })
            present(alert, orElse: { completionHandler(false) })
        }

        private func present(_ alert: UIAlertController, orElse fallback: @escaping () -> Void) {
            guard let root = topController() else { fallback(); return }
            root.present(alert, animated: true)
        }

        private func topController() -> UIViewController? {
            let scene = UIApplication.shared.connectedScenes.first as? UIWindowScene
            var top = scene?.windows.first(where: \.isKeyWindow)?.rootViewController
            while let next = top?.presentedViewController { top = next }
            return top
        }
    }
}

#if DEBUG
final class LogSink: NSObject, WKScriptMessageHandler {
    func userContentController(_ c: WKUserContentController, didReceive message: WKScriptMessage) {
        NSLog("SeeAgentsWeb: %@", String(describing: message.body))
    }
}
#endif
