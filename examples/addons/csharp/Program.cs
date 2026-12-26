// A complete Rubber Ring add-on in C# (.NET 8, no packages):  dotnet run -- [http://127.0.0.1:8765]
// It shows a "Greeting" setting and a "Say hello" button in the Rubber Ring panel and closes with Rubber Ring.
// The first time, the panel asks you to Allow it.
using System.Net;
using System.Net.Http.Json;
using System.Text.Json.Nodes;

var baseUrl = (args.Length > 0 ? args[0] : Environment.GetEnvironmentVariable("RUBBER_RING_BASE_URL") ?? "http://127.0.0.1:8765").TrimEnd('/');
const string AddonId = "hello-csharp";
var baseGone = TimeSpan.FromSeconds(20);                    // Rubber Ring crashed (no goodbye): close after this long

var manifest = new JsonObject
{
    ["name"] = "Hello (C#)",
    ["description"] = "A tiny add-on written in C#.",
    ["settings"] = new JsonArray(new JsonObject { ["key"] = "greeting", ["label"] = "Greeting", ["type"] = "text", ["default"] = "Hello from C#!", ["max_length"] = 60 }),
    ["actions"] = new JsonArray(new JsonObject { ["id"] = "hello", ["label"] = "Say hello", ["description"] = "Shows the greeting as a notification card." }),
};

using var http = new HttpClient { Timeout = TimeSpan.FromSeconds(30) };
var token = "";
var config = new JsonObject();
DateTime? lastContact = null;                               // null = never talked to Rubber Ring yet (then we just keep waiting)

async Task<(HttpStatusCode Status, JsonObject Body)> Call(HttpMethod method, string path, JsonObject? body = null)
{
    using var request = new HttpRequestMessage(method, baseUrl + path);
    request.Headers.Add("X-Rubber-Ring-Addon-Token", token);
    if (body is not null) request.Content = JsonContent.Create(body);
    using var response = await http.SendAsync(request);
    lastContact = DateTime.UtcNow;
    var text = await response.Content.ReadAsStringAsync();
    return (response.StatusCode, text.Length > 0 ? JsonNode.Parse(text)!.AsObject() : new JsonObject());
}

async Task<bool> Connect()
{
    var (status, body) = await Call(HttpMethod.Post, "/v1/addons/connect", new JsonObject { ["addon_id"] = AddonId, ["manifest"] = manifest.DeepClone() });
    if (status == HttpStatusCode.Forbidden && body["denied"]?.GetValue<bool>() == true) { Console.WriteLine(body["error"]); Environment.Exit(0); }
    if (status != HttpStatusCode.OK) return false;
    token = body["token"]!.GetValue<string>();
    config = body["config"]?.AsObject() ?? new JsonObject();
    Console.WriteLine(body["approval"]?.GetValue<string>() == "pending" ? "Connected. Open the Rubber Ring panel and press Allow." : "Connected.");
    return true;
}

async Task Answer(JsonObject message)
{
    var greeting = config["greeting"]?.GetValue<string>() ?? "Hello!";
    await Call(HttpMethod.Post, "/v1/toast", new JsonObject { ["title"] = greeting, ["label"] = "HELLO", ["sound"] = "chime" });
    await Call(HttpMethod.Post, $"/v1/addons/{AddonId}/results",
        new JsonObject { ["request_id"] = message["request_id"]!.GetValue<string>(), ["ok"] = true, ["output"] = $"Said: {greeting}" });
}

while (true)
{
    try
    {
        if (token.Length == 0 && !await Connect()) throw new HttpRequestException("not connected");
        var (status, body) = await Call(HttpMethod.Get, $"/v1/addons/{AddonId}/poll?wait=10");
        if (status == HttpStatusCode.OK)
        {
            foreach (var node in body["messages"]!.AsArray())
            {
                var message = node!.AsObject();
                switch (message["type"]!.GetValue<string>())
                {
                    case "config": case "approved": config = message["config"]?.AsObject() ?? config; break;   // new settings
                    case "action": _ = Answer(message); break;                                                  // a button was pressed
                    case "shutdown": case "disconnect": case "denied": Console.WriteLine("Closing."); return;   // close with Rubber Ring
                }
            }
        }
        else if (status is HttpStatusCode.Forbidden or HttpStatusCode.Gone) token = "";                        // session gone: connect again
    }
    catch (Exception error) when (error is HttpRequestException or TaskCanceledException)
    {
        if (lastContact is not null && DateTime.UtcNow - lastContact > baseGone) { Console.WriteLine("Rubber Ring is gone."); return; }
        await Task.Delay(2500);                                                                                 // not running (yet): keep trying
    }
}
