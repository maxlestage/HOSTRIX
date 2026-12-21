<?php
// A PHP site ready for HOSTRIX: PHP serves public/ on $PORT, and /health
// answers ok.
$path = parse_url($_SERVER['REQUEST_URI'] ?? '/', PHP_URL_PATH);
if ($path === '/health') {
    header('content-type: text/plain');
    echo 'ok';
    return;
}
?>
<!doctype html>
<html lang="en">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Hello from PHP</title>
<h1>Hello from PHP</h1>
<p>Served by HOSTRIX, PHP <?= htmlspecialchars(PHP_VERSION) ?>.</p>
